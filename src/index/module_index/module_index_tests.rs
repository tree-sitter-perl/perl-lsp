use crate::solver::graph::Beside;
use crate::model::file_analysis::ObjectOf;
use crate::model::file_analysis::Acquire;
use crate::model::file_analysis::format_type_shape;
use crate::index::stored_rows::InMemory;
use super::*;

// Test-only registration helpers live here, not in a production part, so the
// layering allowlist's whole-copy counts stay about production sites.
impl ModuleIndex {
    /// Register `fa` as a project file through its language's front door
    /// (whole copy, every name feed).
    pub(crate) fn publish_map_for_test(&self, map: crate::build::dependency_map::DependencyMap) {
        self.core.publish_dependency_map(Arc::new(map));
    }

    pub(crate) fn insert_workspace_for_test(&self, path: PathBuf, fa: FileAnalysis) -> Arc<FileAnalysis> {
        let arc = Arc::new(fa);
        self.insert_workspace_arc_for_test(path, Arc::clone(&arc));
        arc
    }

    pub(crate) fn insert_workspace_arc_for_test(&self, path: PathBuf, fa: Arc<FileAnalysis>) {
        if crate::build::language_driver::LanguageRegistry::is_pack_language(&fa.language) {
            self.register_symbols(path, fa);
        } else {
            self.register_workspace_module(path, fa);
        }
    }

    /// The registered copy at `path`.
    pub(crate) fn workspace_file_for_test(&self, path: &std::path::Path) -> Option<Arc<FileAnalysis>> {
        let path = crate::util::canonical_path::CanonicalPath::resolve(path);
        self.core.all_files.get(&path).map(|e| Arc::clone(&e.value().analysis))
    }
}

fn parse_source_to_cached(source: &str, module_name: &str) -> Arc<CachedModule> {
    use tree_sitter::Parser;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let analysis = crate::build::builder::build(&tree, source.as_bytes());
    Arc::new(CachedModule::new(
        crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from(format!("/fake/{}.pm", module_name.replace("::", "/")))),
        Arc::new(analysis),
    ))
}

/// Slice-2 crux (R1): a bag-EVICTED cached analysis, queried through
/// `bag_present`, rehydrates to a bag-PRESENT analysis via the pack index's
/// `PackBagCache` — byte-identical bag whether the LRU retains (cap>0) or
/// re-decodes every time (cap==0). This is the seam every cross-file TYPE
/// query routes through; if it regressed, references/goto stay green while
/// type inference silently returns None into evicted files.
#[test]
fn bag_present_rehydrates_evicted_at_both_caps() {
    use crate::index::pack_bag_cache::PackBagCache;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\nsub name { my $s = shift; return 'w'; }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let full_bag_len = full.analysis.witnesses.len();
    assert!(full_bag_len > 0, "fixture must have a populated bag");
    let path = full.path.clone();

    // The resident copy the index would register: bag stripped.
    let mut stripped = (*full.analysis).clone();
    stripped.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    assert!(stripped.bag_is_evicted() && stripped.witnesses.is_empty());
    let stripped_cached = Arc::new(CachedModule::new(path.clone(), Arc::new(stripped)));

    for cap in [8 * 1024 * 1024usize, 0] {
        // Loader hands back the FULL analysis (as SQLite would after decode).
        let full_for_loader = full.analysis.clone();
        let cache = Arc::new(PackBagCache::new(cap, move |_p, _want_bag: bool| {
            Ok((*full_for_loader).clone())
        }));
        let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
        let got = idx.bag_present(&stripped_cached);
        assert!(!got.bag_is_evicted(), "cap={cap}: rehydrated must be bag-present");
        assert_eq!(
            got.witnesses.len(),
            full_bag_len,
            "cap={cap}: rehydrated bag must be byte-identical in length"
        );
    }

    // A non-evicted cached analysis (open doc / Perl hub) is a cheap pass-
    // through — no cache, no rehydration, same bag.
    let hub = ModuleIndex::new_for_cli(); // no bag_cache
    let got = hub.bag_present(&full);
    assert_eq!(got.witnesses.len(), full_bag_len);
    assert!(!got.bag_is_evicted());
}

/// The symbols-axis reader: a bag-only-evicted copy (the @INC strip) answers
/// with the RESIDENT arc — no loader call, no whole-blob decode — because the
/// MRO existence walk reads only symbols. A symbols-evicted copy (workspace
/// strip) still rehydrates. If the fast path regressed, every idle-sweep
/// ancestor hop would re-decode a blob to scan symbols it already holds.
#[test]
fn symbols_present_answers_resident_when_only_bag_evicted() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::CrossFileLookup;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let path = full.path.clone();

    // Loader that PANICS: proof the bag-only-evicted path never rehydrates.
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, |_p: &std::path::Path, _want_bag: bool| {
        panic!("symbols_present must not rehydrate a symbols-resident copy")
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);

    let mut bag_only = (*full.analysis).clone();
    bag_only.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    let bag_only_cached = Arc::new(CachedModule::new(path.clone(), Arc::new(bag_only)));
    let got = idx.symbols_present(&bag_only_cached);
    assert!(
        Arc::ptr_eq(&got, &bag_only_cached.analysis),
        "bag-only-evicted copy answers resident (ptr-identical)"
    );
    assert!(got.has_sub_in_package("make", "Widget"));

}

/// The absence-as-answer tripwire: a WORKSPACE-strip copy (bag + refs +
/// SYMBOLS evicted) asked an existence question whose true answer is YES
/// must rehydrate and answer YES. If `symbols_present` ever degrades to
/// "resident or empty", the evicted-empty symbol table reads as "class
/// defines nothing" — goto-def/hover silently resolve to nothing, no error,
/// no crash. Empty from this reader must always mean genuinely-no-symbol.
#[test]
fn symbols_present_rehydrates_evicted_symbols_never_absence_by_eviction() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::CrossFileLookup;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let full_for_loader = full.analysis.clone();
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, move |_p: &std::path::Path, _want_bag: bool| {
        Ok((*full_for_loader).clone())
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
    let mut stripped = (*full.analysis).clone();
    stripped.evict_to(crate::model::file_analysis::Residency::Skeleton);
    assert!(stripped.symbols_are_evicted(), "fixture must model the workspace strip");
    let stripped_cached = Arc::new(CachedModule::new(full.path.clone(), Arc::new(stripped)));
    let got = idx.symbols_present(&stripped_cached);
    assert!(!got.symbols_are_evicted(), "rehydrated view carries symbols");
    assert!(
        got.has_sub_in_package("make", "Widget"),
        "true-YES existence must survive symbol eviction"
    );
}

/// A member list reads a class's fields out of every file declaring it, and a
/// field is a symbol: a whole copy would fill the cache with type facts nobody
/// reads and push out the copies the next file needs.
#[test]
fn listing_a_classs_fields_loads_no_type_facts() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::{Acquire, CrossFileLookup, Residency};
    use std::sync::Mutex;
    let full = parse_source_to_cached("use v5.38; use feature 'class';\nclass Widget {\n    field $size;\n    method grow { return 1 }\n}\n1;\n", "Widget");
    let asked: Arc<Mutex<Vec<bool>>> = Arc::default();
    let (log, stored) = (asked.clone(), full.analysis.clone());
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, move |_p: &std::path::Path, want_bag: bool| {
        log.lock().unwrap().push(want_bag);
        let mut copy = (*stored).clone();
        if !want_bag {
            copy.evict_to(Residency::RowsOnly);
        }
        Ok(copy)
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
    let mut stripped = (*full.analysis).clone();
    stripped.evict_to(Residency::Skeleton);
    idx.insert_cache("Widget", Some(Arc::new(CachedModule::new(full.path.clone(), Arc::new(stripped)))));
    assert!(!idx.visible_def_candidates("Widget", Acquire::Held).is_empty(), "the class's file is a candidate");

    let asker = parse_source_to_cached("1;\n", "Asker").analysis.clone();
    let fields: Vec<String> = asker
        .complete_members_for_class("Widget", Some(&idx), None, true, None)
        .into_iter()
        .map(|c| c.label)
        .filter(|l| l.contains("size"))
        .collect();
    assert_eq!(fields, ["$size"]);
    assert!(!asked.lock().unwrap().contains(&true), "loads that wanted type facts: {:?}", asked.lock().unwrap());
}

/// The refs-axis reader's resident fast path: a bag-only-evicted copy (the
/// @INC strip leaves refs AND symbols resident) answers with the resident
/// arc — no decode. The panicking loader is the proof.
#[test]
fn refs_present_answers_resident_when_only_bag_evicted() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::CrossFileLookup;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\nWidget::make('Widget');\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, |_p: &std::path::Path, _want_bag: bool| {
        panic!("refs_present must not rehydrate a rows-resident copy")
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
    let mut bag_only = (*full.analysis).clone();
    bag_only.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    let cached = Arc::new(CachedModule::new(full.path.clone(), Arc::new(bag_only)));
    let got = idx.refs_present(&cached);
    assert!(Arc::ptr_eq(&got, &cached.analysis), "rows-resident copy answers resident");
    assert!(got.refs().len() > 0, "refs axis is populated on the fast path");
}

/// The absence-as-answer tripwire for the refs axis: a WORKSPACE-strip copy
/// (bag + refs + symbols evicted) asked a refs question whose true answer is
/// non-empty must rehydrate and answer it. If `refs_present` ever degrades
/// to "resident or empty", the evicted-empty ref table reads as "this file
/// has no matching refs" — `references` under-reports with no error, and
/// gold may hold no row covering the missing file.
#[test]
fn refs_present_rehydrates_evicted_refs_never_absence_by_eviction() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::CrossFileLookup;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\nWidget::make('Widget');\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let full_for_loader = full.analysis.clone();
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, move |_p: &std::path::Path, _want_bag: bool| {
        Ok((*full_for_loader).clone())
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
    let mut stripped = (*full.analysis).clone();
    stripped.evict_to(crate::model::file_analysis::Residency::Skeleton);
    assert!(stripped.refs_are_evicted(), "fixture must model the workspace strip");
    let cached = Arc::new(CachedModule::new(full.path.clone(), Arc::new(stripped)));
    let got = idx.refs_present(&cached);
    assert!(!got.refs_are_evicted(), "rehydrated view carries refs");
    assert!(!got.symbols_are_evicted(), "rehydrated view carries symbols (matcher reads both)");
    assert!(
        got.refs().iter().any(|r| r.target_name.contains("make")),
        "true non-empty refs answer must survive eviction"
    );
}

#[test]
fn test_resolve_module_list_util() {
    let idx = ModuleIndex::new_for_test();
    let path = idx.resolve_module("List::Util");
    if !idx.inc_paths().is_empty() {
        assert!(path.is_some(), "List::Util should be resolvable");
        let p = path.unwrap();
        assert!(p.to_str().unwrap().contains("List/Util.pm"));
    }
}

#[test]
fn test_extract_exports_list_util() {
    let idx = ModuleIndex::new_for_test();
    if idx.inc_paths().is_empty() {
        return;
    }
    let cached = idx.get_cached_blocking("List::Util");
    assert!(cached.is_some(), "Should parse List::Util");
    let cached = cached.unwrap();
    assert!(
        cached.analysis.export_ok.contains(&"first".to_string()),
        "List::Util should export_ok 'first', got: {:?}",
        cached.analysis.export_ok
    );
    assert!(
        cached.analysis.export_ok.contains(&"any".to_string()),
        "List::Util should export_ok 'any'"
    );
    assert!(
        cached.analysis.export_ok.contains(&"min".to_string()),
        "List::Util should export_ok 'min'"
    );
}

#[test]
fn test_module_resolution_not_found() {
    let idx = ModuleIndex::new_for_test();
    assert!(idx.resolve_module("Nonexistent::Module::XYZ123").is_none());
}

#[test]
fn test_resolver_thread_flow() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    if idx.inc_paths().is_empty() {
        return;
    }
    idx.request(crate::build::dependency_map::Ask::Name("Carp".to_string()));
    assert!(
        idx.wait_resolved("Carp", std::time::Duration::from_secs(10)),
        "Carp should be resolved via thread"
    );
    let cached = idx.get_cached("Carp", Acquire::Land).unwrap();
    assert!(
        cached.analysis.export.contains(&"carp".to_string()),
        "Carp should export 'carp', got: {:?}",
        cached.analysis.export
    );
    assert!(
        cached.analysis.export.contains(&"croak".to_string()),
        "Carp should export 'croak'"
    );
}

#[test]
fn test_find_exporters() {
    let idx = ModuleIndex::new_for_test();

    let foobar_src = "package Foo::Bar;\nour @EXPORT = qw(alpha);\nour @EXPORT_OK = qw(beta);\nsub alpha {}\nsub beta {}\n1;";
    idx.insert_cache(
        "Foo::Bar",
        Some(parse_source_to_cached(foobar_src, "Foo::Bar")),
    );

    let bazqux_src =
        "package Baz::Qux;\nour @EXPORT_OK = qw(beta gamma);\nsub beta {}\nsub gamma {}\n1;";
    idx.insert_cache(
        "Baz::Qux",
        Some(parse_source_to_cached(bazqux_src, "Baz::Qux")),
    );

    assert_eq!(idx.find_exporters("alpha"), vec!["Foo::Bar"]);
    assert_eq!(idx.find_exporters("beta"), vec!["Baz::Qux", "Foo::Bar"]);
    assert!(idx.find_exporters("nonexistent").is_empty());
}

/// Two modules export `load`: one that dies, one whose value nothing types.
/// Which one the call runs is not known, so it may come back.
#[test]
fn a_call_two_modules_export_never_returns_only_when_neither_does() {
    use crate::model::witnesses::ReadPoint;
    let typed = |other: &str| {
        let idx = ModuleIndex::new_for_test();
        for (name, body) in [("A::Dies", "die 'renamed'"), ("B::Loads", other)] {
            let src = format!("package {name};\nour @EXPORT = qw(load);\nsub load {{ {body} }}\n1;");
            idx.insert_cache(name, Some(parse_source_to_cached(&src, name)));
        }
        let fa = parse_source_to_cached("package T;\nuse B::Loads;\nmy $x = load(1);\n$x;\n1;", "T");
        fa.analysis.inferred_type_via_bag_ctx("$x", ReadPoint::position(tree_sitter::Point { row: 3, column: 0 }), Some(&idx))
    };
    assert_ne!(typed("my ($s) = @_; return $s->decode"), Some(InferredType::Never));
    assert_eq!(typed("exit 1"), Some(InferredType::Never));
}

#[test]
fn test_find_exporters_uses_reverse_index() {
    let idx = ModuleIndex::new_for_test();
    let src = "package My::Mod;\nour @EXPORT = qw(foo);\nour @EXPORT_OK = qw(bar);\nsub foo {}\nsub bar {}\n1;";
    idx.insert_cache("My::Mod", Some(parse_source_to_cached(src, "My::Mod")));

    assert!(!idx.modules_with_symbol("foo").is_empty());
    assert!(!idx.modules_with_symbol("bar").is_empty());
    assert_eq!(idx.find_exporters("foo"), vec!["My::Mod"]);
    assert_eq!(idx.find_exporters("bar"), vec!["My::Mod"]);
}

#[test]
fn test_find_exporters_exporter_extensible() {
    // Names declared via `export(...)` and `:Export` attributes are
    // discoverable cross-file — the goto-def proxy for a consumer's import.
    let idx = ModuleIndex::new_for_test();
    let src = "package My::Ext;\nuse Exporter::Extensible -exporter_setup => 1;\nexport(qw( foo $bar -tag ));\nsub foo {}\nsub bar :Export {}\n1;";
    idx.insert_cache("My::Ext", Some(parse_source_to_cached(src, "My::Ext")));
    assert_eq!(idx.find_exporters("foo"), vec!["My::Ext"]);
    assert_eq!(idx.find_exporters("bar"), vec!["My::Ext"]);
    // Sigil'd / tag entries aren't subs — not advertised.
    assert!(idx.find_exporters("$bar").is_empty());
    assert!(idx.find_exporters("-tag").is_empty());
}

#[test]
fn test_find_exporters_exporter_declare() {
    let idx = ModuleIndex::new_for_test();
    let src = "package My::Decl;\nuse Exporter::Declare;\ndefault_export foo => sub { 1 };\nexport bar => sub { 2 };\nexports qw/a b/;\nsub bar {}\n1;";
    idx.insert_cache("My::Decl", Some(parse_source_to_cached(src, "My::Decl")));
    assert_eq!(idx.find_exporters("foo"), vec!["My::Decl"]);
    assert_eq!(idx.find_exporters("bar"), vec!["My::Decl"]);
    assert_eq!(idx.find_exporters("a"), vec!["My::Decl"]);
}

#[test]
fn test_find_exporters_importer_menu() {
    let idx = ModuleIndex::new_for_test();
    let src = "package My::Menu;\nsub IMPORTER_MENU {\n  return ( export => [qw/foo bar/], export_ok => ['baz'] );\n}\nsub foo {}\n1;";
    idx.insert_cache("My::Menu", Some(parse_source_to_cached(src, "My::Menu")));
    assert_eq!(idx.find_exporters("foo"), vec!["My::Menu"]);
    assert_eq!(idx.find_exporters("baz"), vec!["My::Menu"]);
}

#[test]
fn test_get_return_type_cached() {
    use crate::model::file_analysis::InferredType;

    let idx = ModuleIndex::new_for_test();

    // Source with two exported subs with clear return types.
    let src = r#"
package Config::DB;
our @EXPORT_OK = qw(get_config make_obj);

sub get_config {
    return { host => 'localhost', port => 5432 };
}

sub make_obj {
    return MyClass->new;
}

1;
"#;
    idx.insert_cache(
        "Config::DB",
        Some(parse_source_to_cached(src, "Config::DB")),
    );

    assert!(
        idx.get_return_type_cached("get_config").is_some_and(|t| t.is_hash_shaped()),
        "hash-shaped",
    );
    assert_eq!(
        idx.get_return_type_cached("make_obj"),
        Some(InferredType::ClassName(ObjectOf::exactly("MyClass")))
    );
    assert_eq!(idx.get_return_type_cached("nonexistent"), None);
}

#[test]
fn runtime_exporter_names_resolve_as_exporters() {
    // A package whose exports come from a runtime exporter setup
    // (Sub::Exporter / Moose::Exporter / Type::Library) must be found
    // by `find_exporters` so consumer goto-def / diagnostics resolve.
    let idx = ModuleIndex::new_for_test();

    let sub_exp = "package Sugar::Sub;\n\
        use Sub::Exporter -setup => { exports => [qw/sweeten/] };\n\
        sub sweeten { }\n1;";
    idx.insert_cache("Sugar::Sub", Some(parse_source_to_cached(sub_exp, "Sugar::Sub")));

    let moose_exp = "package Sugar::Moose;\n\
        use Moose::Exporter;\n\
        Moose::Exporter->setup_import_methods(as_is => [qw/has_column/]);\n\
        sub has_column { }\n1;";
    idx.insert_cache("Sugar::Moose", Some(parse_source_to_cached(moose_exp, "Sugar::Moose")));

    let type_lib = "package My::Types;\n\
        use Type::Library -base;\n\
        __PACKAGE__->add_type({ name => 'PositiveInt' });\n\
        sub PositiveInt { }\n1;";
    idx.insert_cache("My::Types", Some(parse_source_to_cached(type_lib, "My::Types")));

    assert_eq!(idx.find_exporters("sweeten"), vec!["Sugar::Sub"]);
    assert_eq!(idx.find_exporters("has_column"), vec!["Sugar::Moose"]);
    assert_eq!(idx.find_exporters("PositiveInt"), vec!["My::Types"]);
}

#[test]
fn test_children_index_direct_and_transitive() {
    let idx = ModuleIndex::new_for_test();

    let role = "package My::Role;\nuse Moo::Role;\nrequires 'fetch';\n1;";
    idx.insert_cache("My::Role", Some(parse_source_to_cached(role, "My::Role")));

    // Direct composer.
    let composer = "package My::Composer;\nuse Moo;\nwith 'My::Role';\nsub fetch { }\n1;";
    idx.insert_cache("My::Composer", Some(parse_source_to_cached(composer, "My::Composer")));

    // Role-composing-role, then a composer of THAT role — the
    // transitive hop the descendant walk must reach.
    let subrole = "package My::SubRole;\nuse Moo::Role;\nwith 'My::Role';\n1;";
    idx.insert_cache("My::SubRole", Some(parse_source_to_cached(subrole, "My::SubRole")));
    let deep = "package My::Deep;\nuse Moo;\nwith 'My::SubRole';\nsub fetch { }\n1;";
    idx.insert_cache("My::Deep", Some(parse_source_to_cached(deep, "My::Deep")));

    assert_eq!(
        idx.modules_with_parent("My::Role"),
        vec!["My::Composer", "My::SubRole"],
        "direct children only",
    );

    let mut packages: Vec<String> = Vec::new();
    idx.for_each_descendant_package("My::Role", |pkg, _cached| {
        packages.push(pkg.to_string());
        std::ops::ControlFlow::Continue(())
    });
    packages.sort();
    assert_eq!(
        packages,
        vec!["My::Composer", "My::Deep", "My::SubRole"],
        "descendant walk crosses the role-composing-role hop",
    );
}

#[test]
fn test_children_index_is_purged_when_the_project_claims_a_landed_file() {
    // The children edge a dependency landing fed must go when a front door
    // registers the same file as the project's without the parent.
    let idx = ModuleIndex::new_for_test();
    let child = "package Kid;\nuse parent 'Base::Class';\n1;";
    idx.insert_cache("Kid", Some(parse_source_to_cached(child, "Kid")));
    assert_eq!(idx.modules_with_parent("Base::Class"), vec!["Kid"]);

    // Re-registration with the parent edge gone must drop the stale edge.
    let orphaned = "package Kid;\nsub solo { }\n1;";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(orphaned, None).unwrap();
    let analysis = Arc::new(crate::build::builder::build(&tree, orphaned.as_bytes()));
    idx.register_workspace_module(PathBuf::from("/fake/Kid.pm"), analysis);
    assert!(
        idx.modules_with_parent("Base::Class").is_empty(),
        "purge on re-registration must drop the stale parent edge",
    );
    assert_eq!(
        idx.file_role(&crate::util::canonical_path::CanonicalPath::resolve(PathBuf::from("/fake/Kid.pm"))),
        Some(crate::model::file_analysis::FileRole::Workspace),
        "the project's registration replaces the landing",
    );
}

/// Include-closure visibility: two files each declare `class Box`. A scoped
/// lookup resolves to the `Box` the querying file can SEE (its include set),
/// not the global path-order winner — and falls back to that winner when NONE
/// is reachable (no legit indirect resolution is dropped). `ScopedLookup` /
/// `docs/adr/macro-handling.md`, "the include-closure lie".
#[cfg(feature = "cpp")]
#[test]
fn get_cached_scoped_prefers_reachable_same_name_class() {
    use std::collections::HashSet;
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("cpp").expect("cpp driver");
    let a = Arc::new(driver.analyze_with_path(
        "class Box { public: void a_only(); };\n",
        Some(std::path::Path::new("/fake/a.cpp")),
    ));
    let b = Arc::new(driver.analyze_with_path(
        "class Box { public: void b_only(); };\n",
        Some(std::path::Path::new("/fake/b.cpp")),
    ));
    let idx = ModuleIndex::new_for_test();
    idx.register_symbols(PathBuf::from("/fake/a.cpp"), a);
    idx.register_symbols(PathBuf::from("/fake/b.cpp"), b);

    let has = |m: &Option<Arc<CachedModule>>, name: &str| {
        m.as_ref()
            .is_some_and(|c| c.analysis.symbols().iter().any(|s| s.name == name))
    };
    let scope = |p: &str| -> HashSet<String> { [p.to_string()].into_iter().collect() };

    // Empty scope = global winner: smallest canonical path (a.cpp).
    assert!(has(&idx.get_cached_scoped("Box", &HashSet::new(), Acquire::Land), "a_only"));
    // Scoped to each file → THAT file's Box.
    assert!(has(&idx.get_cached_scoped("Box", &scope("/fake/b.cpp"), Acquire::Land), "b_only"));
    assert!(has(&idx.get_cached_scoped("Box", &scope("/fake/a.cpp"), Acquire::Land), "a_only"));
    // Scope names an unrelated file → nothing reachable → global winner (a.cpp).
    assert!(has(&idx.get_cached_scoped("Box", &scope("/fake/other.cpp"), Acquire::Land), "a_only"));
}

/// Completion GATHERING over the include closure: only names with a candidate
/// inside the visibility set are enumerated — unlike resolution there is NO
/// global fallback, so a file that doesn't include a header never gets its
/// names offered. Deterministic (sorted by name).
#[cfg(feature = "cpp")]
#[test]
fn visible_defs_with_prefix_gates_on_closure() {
    use std::collections::HashSet;
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("cpp").expect("cpp driver");
    let header = Arc::new(driver.analyze_with_path(
        "enum opcode { OP_NULL, OP_SCOPE };\nint op_name(int t);\n",
        Some(std::path::Path::new("/fake/opcodes.h")),
    ));
    let other = Arc::new(driver.analyze_with_path(
        "int OP_ELSEWHERE = 1;\n",
        Some(std::path::Path::new("/fake/other.h")),
    ));
    let idx = ModuleIndex::new_for_test();
    idx.register_symbols(PathBuf::from("/fake/opcodes.h"), header);
    idx.register_symbols(PathBuf::from("/fake/other.h"), other);

    let closure: HashSet<String> = ["/fake/opcodes.h".to_string()].into_iter().collect();
    let names: Vec<String> = idx
        .visible_defs_with_prefix("OP_", &closure)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    // Sorted, closure-gated: OP_ELSEWHERE (other.h, unreachable) excluded.
    assert_eq!(names, vec!["OP_NULL", "OP_SCOPE"]);
    let funcs: Vec<String> = idx
        .visible_defs_with_prefix("op_", &closure)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(funcs, vec!["op_name"]);
    // Empty closure ⇒ nothing (no global fallback for gathering).
    assert!(idx.visible_defs_with_prefix("OP_", &HashSet::new()).is_empty());
}

/// The in-session inverse of `register_symbols` (H1): unregistering a file
/// removes its `all_defs` candidates and re-picks the global cache winner
/// among the survivors with the SAME total order registration uses.
#[cfg(feature = "cpp")]
#[test]
fn unregister_file_removes_defs_and_repicks_winner() {
    use std::collections::HashSet;
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("cpp").expect("cpp driver");
    let a = Arc::new(driver.analyze_with_path(
        "class Box { public: void a_only(); };\n",
        Some(std::path::Path::new("/fake/a.cpp")),
    ));
    let b = Arc::new(driver.analyze_with_path(
        "class Box { public: void b_only(); };\n",
        Some(std::path::Path::new("/fake/b.cpp")),
    ));
    let idx = ModuleIndex::new_for_test();
    idx.register_symbols(PathBuf::from("/fake/a.cpp"), a);
    idx.register_symbols(PathBuf::from("/fake/b.cpp"), b);

    let has = |m: &Option<Arc<CachedModule>>, name: &str| {
        m.as_ref()
            .is_some_and(|c| c.analysis.symbols().iter().any(|s| s.name == name))
    };
    // a.cpp holds the winner slot (smallest path).
    assert!(has(&idx.get_cached("Box", Acquire::Land), "a_only"));

    idx.unregister_file(std::path::Path::new("/fake/a.cpp"));
    // The slot re-picks the surviving candidate...
    assert!(has(&idx.get_cached("Box", Acquire::Land), "b_only"));
    // ...and the departed candidate is gone from the scoped view too.
    let scope: HashSet<String> = ["/fake/a.cpp".to_string()].into_iter().collect();
    assert!(has(&idx.get_cached_scoped("Box", &scope, Acquire::Land), "b_only"));

    idx.unregister_file(std::path::Path::new("/fake/b.cpp"));
    assert!(idx.get_cached("Box", Acquire::Land).is_none(), "no survivors: slot removed");
}

/// A changed file re-registers via unregister-then-register (the
/// `PackInvalidator` swap): names its new version no longer defines
/// must not linger in any view.
#[cfg(feature = "cpp")]
#[test]
fn edit_swap_drops_names_the_new_version_lost() {
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("cpp").expect("cpp driver");
    let v1 = Arc::new(driver.analyze_with_path(
        "class Box { public: int w; };\nint helper();\n",
        Some(std::path::Path::new("/fake/edit.h")),
    ));
    let idx = ModuleIndex::new_for_test();
    idx.register_symbols(PathBuf::from("/fake/edit.h"), v1);
    assert!(idx.get_cached("Box", Acquire::Land).is_some());
    assert!(idx.get_cached("helper", Acquire::Land).is_some());

    let v2 = Arc::new(driver.analyze_with_path(
        "class Crate { public: int w; };\n",
        Some(std::path::Path::new("/fake/edit.h")),
    ));
    idx.unregister_file(std::path::Path::new("/fake/edit.h"));
    idx.register_symbols(PathBuf::from("/fake/edit.h"), v2);
    assert!(idx.get_cached("Box", Acquire::Land).is_none(), "dropped class gone");
    assert!(idx.get_cached("helper", Acquire::Land).is_none(), "dropped function gone");
    assert!(idx.get_cached("Crate", Acquire::Land).is_some(), "new class registered");
}

/// Registration-owned strip: the name/edge feeds and the class-rank record
/// are extracted from the WHOLE analysis before `symbols` evicts, so
/// lookups, tie-breaks, and the unregister inverse all survive a
/// symbol-stripped resident copy.
#[test]
fn register_symbols_stripping_feeds_before_evict() {
    use crate::index::pack_bag_cache::PackBagCache;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    let full_syms = full.analysis.symbols().len();
    assert!(full_syms > 0);
    let path = full.path.clone();

    let idx = ModuleIndex::new_for_cli();
    let arc = idx.register_symbols_stripping((*path).to_path_buf(), (*full.analysis).clone(), crate::model::file_analysis::Residency::Skeleton);
    assert!(arc.symbols_are_evicted() && arc.symbols().is_empty(), "stored copy is stripped");
    assert!(arc.refs_are_evicted());

    // Name lookups still resolve — the feed ran on the whole copy. (`make`
    // is a Sub — C-linkage-visible; a Perl Package symbol is not part of
    // the pack feed, so the sub name is the right probe here.)
    let hit = idx.get_cached("make", Acquire::Land).expect("sub name registered pre-strip");
    assert_eq!(hit.path, path);
    assert!(!idx.def_candidates("make", Acquire::Land).is_empty(), "candidate table fed pre-strip");

    // whole_present rehydrates symbols through the LRU.
    let full_for_loader = full.analysis.clone();
    let cache = std::sync::Arc::new(PackBagCache::new(1024 * 1024, move |_p, _want_bag: bool| {
        Ok((*full_for_loader).clone())
    }));
    let idx2 = ModuleIndex::new_for_cli().with_bag_cache(cache);
    let whole = idx2.whole_present(&hit);
    assert!(!whole.symbols_are_evicted());
    assert_eq!(whole.symbols().len(), full_syms);

    // The unregister inverse walks the recorded names, not the evicted vec.
    idx.unregister_file(&path);
    assert!(idx.get_cached("make", Acquire::Land).is_none(), "cache slot removed");
    assert!(idx.def_candidates("make", Acquire::Land).is_empty(), "candidates removed");
}

/// The enrichment overlay (R4): a snapshot is cached while its
/// fingerprint key stands (same Arc back), recomputes when a PROVIDER's
/// surface changes, and never mutates the shared workspace Arc.
#[test]
fn enriched_snapshot_caches_and_invalidates_on_provider_change() {
    let idx = ModuleIndex::new_for_test();
    let lib_v1 = parse_source_to_cached(
        "package Lib;\nour @EXPORT_OK = ('make');\nsub make { my %h = (id => 1); return \\%h }\n1;\n",
        "Lib",
    );
    let consumer = parse_source_to_cached(
        "package App;\nuse Lib 'make';\nsub go { my $x = make(); return $x }\n1;\n",
        "App",
    );
    idx.register_workspace_module(
        lib_v1.path.to_path_buf(),
        Arc::clone(&lib_v1.analysis),
    );
    idx.register_workspace_module(
        consumer.path.to_path_buf(),
        Arc::clone(&consumer.analysis),
    );

    let shared_witnesses_before = consumer.analysis.witnesses.len();
    let snap1 = idx.enriched_snapshot(&consumer).expect("snapshot");
    let snap2 = idx.enriched_snapshot(&consumer).expect("snapshot");
    assert!(
        Arc::ptr_eq(&snap1, &snap2),
        "key unchanged: the cached snapshot is returned, not recomputed"
    );
    assert_eq!(
        consumer.analysis.witnesses.len(),
        shared_witnesses_before,
        "the shared workspace Arc is never enriched in place"
    );

    // Provider contract change → the consumer's key moves → recompute.
    let lib_v2 = parse_source_to_cached(
        "package Lib;\nour @EXPORT_OK = ('make', 'other');\nsub make { my %h = (id => 1); return \\%h }\nsub other { return 2 }\n1;\n",
        "Lib",
    );
    idx.register_workspace_module(
        lib_v2.path.to_path_buf(),
        Arc::clone(&lib_v2.analysis),
    );
    let snap3 = idx.enriched_snapshot(&consumer).expect("snapshot");
    assert!(
        !Arc::ptr_eq(&snap1, &snap3),
        "provider surface changed: the stale snapshot must not be served"
    );

    // BODY edit to the consumer itself: the surface fingerprint stands,
    // but the rebuilt analysis is a NEW Arc — the snapshot must derive
    // from it (spans/refs moved even though the contract didn't).
    let consumer_v2 = parse_source_to_cached(
        "package App;\nuse Lib 'make';\nsub go { my $x = make();\n    return $x }\n1;\n",
        "App",
    );
    idx.register_workspace_module(
        consumer_v2.path.to_path_buf(),
        Arc::clone(&consumer_v2.analysis),
    );
    let snap4 = idx.enriched_snapshot(&consumer_v2).expect("snapshot");
    assert!(
        !Arc::ptr_eq(&snap3, &snap4),
        "body edit: the snapshot must derive from the rebuilt analysis"
    );
}

/// @INC providers carry a real registration generation (minted at
/// insert/warm), so a re-resolve moves the consumer's enrichment key even
/// though the provider is a RECORDLESS cache entry (no surface fingerprint —
/// the `None` arm that used to fall back to the Arc pointer). `insert_cache`
/// is the CLI/@INC insertion door; each Some insert mints a fresh gen.
#[test]
fn inc_provider_reresolve_moves_enrichment_key() {
    let idx = ModuleIndex::new_for_test();
    // Consumer imports from an @INC-tier provider inserted name-keyed (no
    // surface record → the recordless enrichment-key arm).
    let consumer = parse_source_to_cached(
        "package App;\nuse Ext::Lib 'make';\nsub go { my $x = make(); return $x }\n1;\n",
        "App",
    );
    idx.register_workspace_module(consumer.path.to_path_buf(), Arc::clone(&consumer.analysis));

    let prov_v1 = parse_source_to_cached(
        "package Ext::Lib;\nour @EXPORT_OK = ('make');\nsub make { return bless {}, 'W1' }\n1;\n",
        "Ext::Lib",
    );
    idx.insert_cache("Ext::Lib", Some(prov_v1));

    let snap1 = idx.enriched_snapshot(&consumer).expect("snapshot v1");
    let snap1b = idx.enriched_snapshot(&consumer).expect("snapshot v1 cached");
    assert!(
        Arc::ptr_eq(&snap1, &snap1b),
        "key stable across queries: the cached snapshot is returned"
    );

    // Re-resolve the provider (content changed): a new generation must move
    // the consumer's key even for a recordless @INC entry.
    let prov_v2 = parse_source_to_cached(
        "package Ext::Lib;\nour @EXPORT_OK = ('make', 'other');\nsub make { return bless {}, 'W2' }\nsub other { return 2 }\n1;\n",
        "Ext::Lib",
    );
    idx.insert_cache("Ext::Lib", Some(prov_v2));

    let snap2 = idx.enriched_snapshot(&consumer).expect("snapshot v2");
    assert!(
        !Arc::ptr_eq(&snap1, &snap2),
        "@INC provider re-resolve (gen bump) must move the enrichment key"
    );
}

/// The R4 always-enriched seams: a closed dep whose answer chains through
/// ITS OWN imports is a raw-bag dead end (the walker pins no edge for
/// imported calls); the fallback-on-miss retry through the enrichment
/// overlay fills it. Two seams, one fixture: B::make's return binds
/// through B's import of C.
#[test]
fn closed_dep_return_type_resolves_through_enriched_overlay() {
    // C: exports thing() with a concrete blessed return.
    let c = parse_source_to_cached(
        "package C;\nour @EXPORT_OK = ('thing');\nsub thing { return bless {}, 'Widget' }\n1;\n",
        "C",
    );
    // B: make()'s return type exists only through B's OWN import of C.
    let b = parse_source_to_cached(
        "package B;\nuse C 'thing';\nour @EXPORT_OK = ('make');\nsub make { my $x = thing(); return $x }\n1;\n",
        "B",
    );
    // A: the querying consumer, imports make from B.
    let a = parse_source_to_cached(
        "package A;\nuse B 'make';\nsub go { my $m = make(); return $m }\n1;\n",
        "A",
    );

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(c.path.to_path_buf(), Arc::clone(&c.analysis));
    idx.register_workspace_module(b.path.to_path_buf(), Arc::clone(&b.analysis));
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));

    // Precondition: B's RAW bag alone can't answer (else the seam proves
    // nothing) — thing() is imported, no local edge.
    assert_eq!(
        b.analysis.sub_return_type_at_arity("make", None),
        None,
        "fixture must dead-end without the index (raw bag)"
    );

    // Seam 1: the imported-sub recursion from A dead-ends on B's raw bag,
    // retries through the enrichment overlay, and resolves Widget.
    let t = a
        .analysis
        .sub_return_type_at_arity_ctx("make", crate::model::witnesses::ArgCount::NoCall, Some(&idx))
        .expect("enriched overlay must fill the closed-dep chain");
    assert_eq!(
        t.class_name().as_deref(),
        Some("Widget"),
        "resolved through B's OWN import of C: {t:?}"
    );

    // Seam 2: the Member cross-file primary — B::make as a method
    // call target.
    let t2 = a
        .analysis
        .find_method_return_type("B", "make", Some(&idx), None)
        .expect("Member chase must fill through the overlay");
    assert_eq!(t2.class_name().as_deref(), Some("Widget"));
}

/// Mutual imports terminate: the thread-local cycle guard declines the
/// re-entrant enrich, the tainted build is remembered as a DECLINE (never
/// cached as a degraded copy, never rebuilt per query), and the acyclic
/// leg still resolves through the raw bag.
#[test]
fn enrichment_cycle_terminates_and_declines_deterministically() {
    let a = parse_source_to_cached(
        "package CycA;\nuse CycB 'bfn';\nour @EXPORT_OK = ('afn');\nsub afn { return bless {}, 'AObj' }\n1;\n",
        "CycA",
    );
    let b = parse_source_to_cached(
        "package CycB;\nuse CycA 'afn';\nour @EXPORT_OK = ('bfn');\nsub bfn { my $y = afn(); return $y }\n1;\n",
        "CycB",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));
    idx.register_workspace_module(b.path.to_path_buf(), Arc::clone(&b.analysis));

    // Terminates (no hang / overflow); B's enrichment resolves afn through
    // A's RAW bag (afn's return is local to A — no cycle needed for it).
    let snap = idx.enriched_snapshot(&b);
    assert!(snap.is_some(), "acyclic leg enriches");
    // And a consumer's query through the seam answers AObj.
    let consumer = parse_source_to_cached(
        "package Cons;\nuse CycB 'bfn';\nsub go { my $r = bfn(); return $r }\n1;\n",
        "Cons",
    );
    let t = consumer
        .analysis
        .sub_return_type_at_arity_ctx("bfn", crate::model::witnesses::ArgCount::NoCall, Some(&idx))
        .expect("cycle must not block the resolvable leg");
    assert_eq!(t.class_name().as_deref(), Some("AObj"));
}

/// The trait DEFAULT stays unenriched-but-correct: an overlay-less impl
/// answers the raw bag view, so the seams' fallback is a no-op there.
#[test]
fn enriched_present_default_is_the_raw_bag() {
    struct Bare(Arc<CachedModule>);
    impl crate::model::file_analysis::CrossFileLookup for Bare {
        fn with_callers(&self, _: &str, _: &mut crate::model::file_analysis::ReadCallers) {
        }
        crate::model::file_analysis::lookup_defaults!(
        from_any_thread,
        declaring_files,
        bodiless_files,
        files_computing_subs,
        unplaced_installs,
        looked_for_in_vain,
        project_file_at,
        exports_of,
        program_of,
        imported_elsewhere,
            stored_rows,
            identity,
        ancestry_identity,
            resolution_epoch,
            callable_ends,
            callable_never_completes, callable_declared,
            member_ends,
            get_cached_scoped,
            def_candidates,
            def_candidates_split, leaf_def_candidates,
            module_member_targets,
            visible_def_candidates,
            visible_declarers,
            by_program,
            always_runs_one_of,
            programs_of,
            visible_def_candidates_widening,
            bag_present,
            enriched_present,
            serves_enriched,
            whole_present,
            symbols_present,
            sweep_consult_answer,
            remember_sweep_consult,
            candidate_may_declare,
            candidate_bag_may_answer,
            refs_present,
            ref_candidate_paths,
            ref_indexed_paths,
            cached_by_path, file_of_source,
            module_has_symbol,
            search_roots,
            file_role,
            workspace_root_path,
            module_path_cached,
            is_scoped,
            include_scope,
            flat_scope,
            for_each_cached_file, for_each_class_name, for_each_filed_name, names_seen,
            for_each_workspace_file,
            for_each_entity_bridged_to_named,
            for_each_handler_bridged_to,
            direct_specializations_of,
            includers_of,
            complete_module_names,
            visible_defs_with_prefix,
        );
        fn get_cached(&self, _m: &str, _acquire: Acquire) -> Option<Arc<CachedModule>> {
            Some(Arc::clone(&self.0))
        }
        fn above_cached(&self, _m: &str) -> crate::model::file_analysis::Above {
            Default::default()
        }
        fn modules_with_symbol(&self, _n: &str) -> Vec<String> {
            Vec::new()
        }
        fn find_exporters(&self, _n: &str) -> Vec<String> {
            Vec::new()
        }
        fn for_each_cached(&self, _f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {}
        fn for_each_entity_bridged_to(
            &self,
            _c: &str,
            _f: &mut dyn FnMut(
                &str,
                &Arc<CachedModule>,
                &crate::model::file_analysis::Symbol,
            ) -> std::ops::ControlFlow<()>,
        ) {
        }
        fn direct_children_of(&self, _p: &str) -> Vec<String> {
            Vec::new()
        }
        fn for_each_loader_shape(
            &self,
            _f: &mut dyn FnMut(&str, &crate::model::file_analysis::ConfigSlot, &crate::model::file_analysis::InferredType),
        ) {
        }
    }
    let cm = parse_source_to_cached("package P;\nsub f { return 1 }\n1;\n", "P");
    let lk = Bare(Arc::clone(&cm));
    let e = crate::model::file_analysis::CrossFileLookup::enriched_present(&lk, &cm);
    let b = crate::model::file_analysis::CrossFileLookup::bag_present(&lk, &cm);
    assert!(Arc::ptr_eq(&e, &b), "default enriched view IS the raw bag view");
}

/// Build a `FileAnalysis` and cache it under `module_name` with a plugin
/// namespace bridging to `bridge_class`, its entity being the named sub.
/// Exercises the bridged-entity hop of the `Member` fallback.
fn cache_bridged(
    idx: &ModuleIndex,
    module_name: &str,
    source: &str,
    entity_sub: &str,
    bridge_class: &str,
) {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(source, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, source.as_bytes());
    let entity_id = fa
        .symbols()
        .iter()
        .find(|s| s.name == entity_sub)
        .map(|s| s.id)
        .expect("entity sub must exist");
    fa.plugin.namespaces.push(crate::model::file_analysis::PluginNamespace {
        id: format!("test:{module_name}"),
        plugin_id: "test".into(),
        kind: "emitter".into(),
        entities: vec![entity_id],
        bridges: vec![crate::model::file_analysis::Home::Class(bridge_class.into())],
        decl_span: crate::model::file_analysis::Span {
            start: tree_sitter::Point { row: 0, column: 0 },
            end: tree_sitter::Point { row: 0, column: 0 },
        },
    });
    idx.insert_cache(
        module_name,
        Some(Arc::new(CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from(format!("/fake/{}.pm", module_name.replace("::", "/")))),
            Arc::new(fa),
        ))),
    );
}

/// Seam (a): a plugin-bridged entity whose return type chains through the
/// bridging file's OWN import. The bridging file is a candidate of the
/// class its helper bridges to, asked with the index like any declarer, so
/// the import resolves.
#[test]
fn bridged_entity_return_resolves_through_its_files_imports() {
    let idx = ModuleIndex::new_for_test();
    // C exports thing() → Widget.
    let c = parse_source_to_cached(
        "package C;\nour @EXPORT_OK = ('thing');\nsub thing { return bless {}, 'Widget' }\n1;\n",
        "C",
    );
    idx.register_workspace_module(c.path.to_path_buf(), Arc::clone(&c.analysis));
    // Br's helper `render` reaches the app's rail; its return exists only
    // through Br's OWN import of C.
    let br = parse_source_to_cached(
        "package Br;\nuse Mojo::Base 'Mojolicious::Plugin';\nuse C 'thing';\nsub register {\n  my ($self, $app) = @_;\n  $app->helper(render => sub { my $x = thing(); return $x });\n}\n1;\n",
        "Br",
    );
    idx.register_workspace_module(br.path.to_path_buf(), Arc::clone(&br.analysis));

    // Precondition: Br alone, with no index, cannot type the helper
    // (thing() is imported), so an answer below came through the index.
    assert_eq!(
        br.analysis.find_method_return_type("mojo-app rail", "render", None, None),
        None,
        "fixture must dead-end without the index"
    );

    let t = idx_find_method_return(&idx, "mojo-app rail", "render");
    assert_eq!(
        t.as_ref().and_then(|t| t.class_name().map(|s| s.to_string())).as_deref(),
        Some("Widget"),
        "bridged entity resolved through Br's import: {t:?}"
    );
}

/// A plugin helper never shadows a method the class inherits: Perl reaches
/// a helper only after the real MRO misses, so the bridging file is asked
/// after the ancestry.
#[test]
fn an_inherited_method_answers_before_a_bridged_helper() {
    let idx = ModuleIndex::new_for_test();
    let base = parse_source_to_cached("package Base;\nsub render { return bless {}, 'Real' }\n1;\n", "Base");
    idx.register_workspace_module(base.path.to_path_buf(), Arc::clone(&base.analysis));
    let br_src = "package Br;\nsub render { return bless {}, 'Fake' }\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(br_src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, br_src.as_bytes());
    let render = fa.symbols().iter().find(|s| s.name == "render").map(|s| s.id).unwrap();
    let zero = crate::model::file_analysis::Span {
        start: tree_sitter::Point { row: 0, column: 0 },
        end: tree_sitter::Point { row: 0, column: 0 },
    };
    fa.plugin.namespaces.push(crate::model::file_analysis::PluginNamespace {
        id: "test:Br".into(),
        plugin_id: "test".into(),
        kind: "emitter".into(),
        entities: vec![render],
        bridges: vec![crate::model::file_analysis::Home::Class("Painter".into())],
        decl_span: zero,
    });
    // The edge the build's writeback mints for a namespace it saw.
    fa.witnesses.push(crate::model::witnesses::Witness {
        attachment: crate::model::witnesses::WitnessAttachment::returns_of("Painter".to_string(), "render".to_string()),
        source: crate::model::witnesses::WitnessSource::Builder("plugin_bridge".into()),
        payload: crate::model::witnesses::WitnessPayload::Edge(crate::model::witnesses::WitnessAttachment::Symbol(render)),
        span: zero,
    });
    idx.insert_cache(
        "Br",
        Some(Arc::new(CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from("/fake/Br.pm")),
            Arc::new(fa),
        ))),
    );

    // Asked from the file declaring Painter, whose own ancestry is the only
    // route to Base.
    let painter = parse_source_to_cached("package Painter;\nuse parent -norequire, 'Base';\n1;\n", "Painter");
    let t = painter.analysis.find_method_return_type("Painter", "render", Some(&idx), None);
    assert_eq!(t.as_ref().and_then(|t| t.class_name().map(|s| s.to_string())).as_deref(), Some("Real"), "{t:?}");
}

/// Route a `Member{owner, name}` query from a throwaway consumer FA
/// through the index (the bridged hop needs a `BagContext` with the index).
fn idx_find_method_return(
    idx: &ModuleIndex,
    class: &str,
    method: &str,
) -> Option<InferredType> {
    let consumer = parse_source_to_cached("package Q;\nsub noop { 1 }\n1;\n", "Q");
    consumer
        .analysis
        .find_method_return_type(class, method, Some(idx), None)
}

/// Seam (b), primary (hop 1): the cross-file `Member{owner, name, Holds}` primary —
/// a typed slot WRITE in the class's OWN file, read from a consumer, resolves
/// through the extracted `attempt` closure. (The enriched-retry twin of this
/// hop is dormant today: Perl slot seeds are build-gated on a resolvable RHS,
/// so a seed that exists already answers on the raw bag. The retry is wired
/// for symmetry with the Member primary; this test guards the refactor
/// that extracted its `attempt` closure.)
#[test]
fn cross_file_slot_type_primary_resolves_hop1() {
    let idx = ModuleIndex::new_for_test();
    let store = parse_source_to_cached(
        "package Store;\nsub init {\n    my $self = shift;\n    $self->{conn} = Conn->new;\n}\n1;\n",
        "Store",
    );
    idx.register_workspace_module(store.path.to_path_buf(), Arc::clone(&store.analysis));

    let app_src =
        "package App;\nsub run {\n    my $s = Store->new;\n    my $c = $s->{conn};\n}\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(app_src, None).unwrap();
    let fa = crate::build::builder::build(&tree, app_src.as_bytes());

    // `$c` rode `Edge(Expr($s->{conn}))`, which drilled `Member{Store, conn, Holds}`
    // into Store's own file (hop 1) and found the `Conn->new` slot write.
    let t = fa.inferred_type_via_bag_ctx(
        "$c",
        crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 4, column: 0 }),
        Some(&idx),
    );
    assert_eq!(
        t.as_ref().and_then(|t| match t.receiver_arms() { [one] => one.class_name().map(|s| s.to_string()), _ => None }).as_deref(),
        Some("Conn"),
        "read narrows via Store's own slot write (cross-file Field primary): {t:?}"
    );
}

/// Seam (c): enrichment is TRANSITIVE through the overlay. A imports `make`
/// from B; B's `make` types only through B's import of C. Enriching A must
/// bake `make → Widget` into A's OWN bag — which requires A's import scan to
/// fall back to B's ENRICHED copy (B's raw bag dead-ends on the imported
/// `thing()`).
/// A class in another file hides its parent's method the same way, though
/// what it returns names nothing here.
#[test]
fn an_untyped_override_in_another_file_hides_the_parents() {
    let idx = ModuleIndex::new_for_test();
    let file = |src: &str, name: &str| {
        let m = parse_source_to_cached(src, name);
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    };
    file("package Par;\nsub conf { return 'path' }\nsub kept { return 'path' }\n1;\n", "Par");
    file(
        "package Kid;\nour @ISA = ('Par');\nsub conf { my $s = shift; return $s->conf }\nsub load { return Settings->load }\n1;\n",
        "Kid",
    );
    let a = parse_source_to_cached("package Below;\nour @ISA = ('Kid', 'Par');\n1;\n", "Below");
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));
    let shown = |class: &str, m: &str| a.analysis.find_method_return_type(class, m, Some(&idx), Some(0)).filter(|t| t.is_known());
    assert_eq!(shown("Kid", "conf"), None);
    assert_eq!(shown("Below", "conf"), None);
    assert_eq!(shown("Below", "kept"), Some(InferredType::text("path")));
}

#[test]
fn an_imported_call_answers_through_two_files() {
    let c = parse_source_to_cached(
        "package C;\nour @EXPORT_OK = ('thing');\nsub thing { return bless {}, 'Widget' }\n1;\n",
        "C",
    );
    let b = parse_source_to_cached(
        "package B;\nuse C 'thing';\nour @EXPORT_OK = ('make');\nsub make { my $x = thing(); return $x }\n1;\n",
        "B",
    );
    let a = parse_source_to_cached(
        "package A;\nuse B 'make';\nsub go { my $m = make(); return $m }\n1;\n",
        "A",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(c.path.to_path_buf(), Arc::clone(&c.analysis));
    idx.register_workspace_module(b.path.to_path_buf(), Arc::clone(&b.analysis));
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));

    // Precondition: A's RAW bag can't type go (make imported, no index).
    assert_eq!(a.analysis.sub_return_type_at_arity("go", None), None);

    let t = a.analysis.sub_return_type_at_arity_ctx("go", crate::model::witnesses::ArgCount::NoCall, Some(&idx)).expect("go returns what C's thing makes");
    assert_eq!(t.class_name().as_deref(), Some("Widget"), "{t:?}");
}

/// Two subs that only return each other's answer never return: the ask ends
/// and says so, asked from either file or from a third.
#[test]
fn subs_that_only_return_each_other_across_files_never_return() {
    let a = parse_source_to_cached(
        "package CycA;\nuse CycB 'bfn';\nour @EXPORT_OK = ('afn');\nsub afn { my $x = bfn(); return $x }\n1;\n",
        "CycA",
    );
    let b = parse_source_to_cached(
        "package CycB;\nuse CycA 'afn';\nour @EXPORT_OK = ('bfn');\nsub bfn { my $y = afn(); return $y }\n1;\n",
        "CycB",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));
    idx.register_workspace_module(b.path.to_path_buf(), Arc::clone(&b.analysis));

    let shown = |cm: &CachedModule, sub: &str| cm.analysis.sub_return_type_at_arity_ctx(sub, crate::model::witnesses::ArgCount::NoCall, Some(&idx));
    assert_eq!(shown(&a, "afn"), Some(InferredType::Never));
    assert_eq!(shown(&b, "bfn"), Some(InferredType::Never));
    let c = parse_source_to_cached("package Third;\nuse CycA;\nmy $f = CycA::afn();\n1;\n", "Third");
    let t = c.analysis.inferred_type_via_bag_ctx("$f", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx));
    assert_eq!(t, Some(InferredType::Never));
}

/// A method that calls itself under other arguments is not a loop with no
/// way out: the inner call may be the one that returns.
#[test]
fn a_method_that_calls_itself_with_another_argument_may_return() {
    let t = parse_source_to_cached(
        "package T;\nsub wrap { my ($self, $x) = @_; return $x if ref $x; return $self->wrap([$x]) }\n\
         sub spin { my ($self, $x) = @_; return $self->spin($x) }\n1;\n",
        "T",
    );
    let u = parse_source_to_cached("package U;\nuse T;\nmy $w = T->wrap('a');\nmy $s = T->spin('a');\n1;\n", "U");
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(t.path.to_path_buf(), Arc::clone(&t.analysis));
    let shown = |var| u.analysis.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(4, 0)), Some(&idx));
    assert_ne!(shown("$w"), Some(InferredType::Never));
    assert_eq!(shown("$s"), Some(InferredType::Never));
}

/// The rehydration-miss tripwire's observable: an evicted registered copy
/// with no rehydration source (no bag cache installed) is served as the
/// stripped resident AND counted — the "absence-as-answer" signature the
/// strict gate (`PERL_LSP_STRICT_RESIDENCY`) turns into a loud crash.
/// Strict mode is off in tests, so this exercises the counting arm.
#[test]
fn rehydration_miss_is_counted_and_serves_resident() {
    let idx = ModuleIndex::new_for_test();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let src = "package Ghost;\nsub boo { return 1 }\n1;\n";
    let tree = parser.parse(src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.evict_to(crate::model::file_analysis::Residency::Skeleton);
    let cm = Arc::new(CachedModule::new(
        crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from("/fake/Ghost.pm")),
        Arc::new(fa),
    ));

    let before = crate::index::module_index::rehydration_miss_count();
    let served = crate::model::file_analysis::CrossFileLookup::bag_present(&idx, &cm);
    assert!(
        Arc::ptr_eq(&served, &cm.analysis),
        "miss degrades to the stripped resident copy, never fabricates"
    );
    assert!(
        crate::index::module_index::rehydration_miss_count() > before,
        "the miss must be counted — silent absence is the flake signature"
    );
}

/// Build a FileAnalysis from source (whole, never registered).
fn build_fa(src: &str) -> crate::model::file_analysis::FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(src, None).unwrap();
    crate::build::builder::build(&tree, src.as_bytes())
}

/// The buffer-vs-disk provenance rule (`SurfaceWrite`): while a doc is
/// open, consumers read its BUFFER, so the freshness baseline must track
/// the open-doc records — a background (disk) re-record must not replace
/// it. The trap this guards: buffer holds a contract change A', background
/// re-records disk state A over it, the user REVERTS the buffer to A — and
/// the revert must read CHANGED (consumers saw A'), not Unchanged against
/// the smuggled disk baseline.
#[test]
fn background_surface_write_yields_to_open_doc_record() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::SurfaceVerdict;
    let idx = ModuleIndex::new_for_test();
    let path = PathBuf::from("/fake/prov/Widget.pm");
    let disk = build_fa("package Widget;\nsub base { 1 }\n1;\n");
    let buffer = build_fa("package Widget;\nsub base { 1 }\nsub extra { 2 }\n1;\n");

    // Indexer records the disk build, then the doc opens.
    assert_eq!(
        idx.record_and_dirty(&path, &disk, SurfaceWrite::Background).verdict,
        SurfaceVerdict::FirstSeen
    );
    idx.mark_doc_open(&path);

    // Buffer gains a contract change — consumers refreshed against A'.
    assert_eq!(
        idx.record_and_dirty(&path, &buffer, SurfaceWrite::OpenDoc).verdict,
        SurfaceVerdict::Changed
    );
    // A background tick re-records the DISK build: suppressed.
    assert_eq!(
        idx.record_and_dirty(&path, &disk, SurfaceWrite::Background).verdict,
        SurfaceVerdict::Unchanged,
        "background write on an open path must yield"
    );
    // The revert: buffer back to the disk state. Baseline must still be
    // the buffer record A' — this is CHANGED, the refresh consumers need.
    assert_eq!(
        idx.record_and_dirty(&path, &disk, SurfaceWrite::OpenDoc).verdict,
        SurfaceVerdict::Changed,
        "revert-to-disk must read Changed against the BUFFER baseline"
    );
}

/// A save registers what the buffer already said, so the record does not
/// move, but the copy other files read their types off does: its consumers
/// are dirty then, once.
#[test]
fn a_save_dirties_the_files_that_read_the_registered_copy() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::SurfaceVerdict;
    let idx = ModuleIndex::new_for_test();
    let (widget, reader) = (PathBuf::from("/fake/prov/Widget.pm"), PathBuf::from("/fake/prov/x.pl"));
    let old = || build_fa("package Widget;\nsub new { bless {}, shift }\nsub base { 1 }\n1;\n");
    let new = || build_fa("package Widget;\nsub new { bless {}, shift }\nsub base { 'a' }\n1;\n");
    let _ = idx.register_workspace_resident(widget.clone(), Arc::new(old()));
    let _ = idx.register_workspace_resident(reader.clone(), Arc::new(build_fa("use Widget;\nmy $r = Widget->new->base;\n")));

    idx.mark_doc_open(&widget);
    assert_eq!(idx.record_and_dirty(&widget, &old(), SurfaceWrite::OpenDoc).verdict, SurfaceVerdict::Unchanged);
    assert_eq!(idx.record_and_dirty(&widget, &new(), SurfaceWrite::OpenDoc).verdict, SurfaceVerdict::Changed);
    let saved = idx.register_workspace_resident(widget.clone(), Arc::new(new()));
    assert_eq!(saved.verdict, SurfaceVerdict::Changed);
    assert!(idx.is_stale(&crate::util::canonical_path::CanonicalPath::resolve(&reader), &saved.dirty));
    assert_eq!(idx.register_workspace_resident(widget.clone(), Arc::new(new())).verdict, SurfaceVerdict::Unchanged);
}

/// A first index solves nothing of what a file answers. The first edit
/// works that out from the row the index stored: one that keeps every
/// answer dirties nobody, one that moves a return its readers. A row that
/// is no longer that build's (another process wrote it) says nothing, so
/// the same harmless edit dirties them too.
#[test]
fn the_first_edit_after_an_index_is_compared_with_the_stored_build() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::surface::SurfaceVerdict;
    let (widget, reader) = (PathBuf::from("/fake/first/Widget.pm"), PathBuf::from("/fake/first/x.pl"));
    let widget_with = |body: &str| build_fa(&format!("package Widget;\nsub new {{ bless {{}}, shift }}\nsub base {{ {body} }}\n1;\n"));
    let edited = |stored: &str, body: &str| {
        let row = Arc::new(widget_with(stored));
        let idx = ModuleIndex::new_for_cli().with_bag_cache(Arc::new(PackBagCache::new(8 * 1024 * 1024, move |_: &std::path::Path, _: bool| Ok((*row).clone()))));
        register_stripped(&idx, widget.clone(), widget_with("return 1"));
        register_stripped(&idx, reader.clone(), build_fa("use Widget;\nmy $r = Widget->new->base;\n"));
        let recorded = idx.core.freshness.mark_of(&widget).expect("recorded");
        assert_eq!(recorded.answers, None, "a first index solves nothing");
        let sd = idx.register_workspace_resident(widget.clone(), Arc::new(widget_with(body)));
        (sd.verdict, idx.is_stale(&crate::util::canonical_path::CanonicalPath::resolve(&reader), &sd.dirty))
    };
    let noted = "my $n = 1; return $n";
    assert_eq!(edited("return 1", noted), (SurfaceVerdict::Unchanged, false));
    assert_eq!(edited("return 1", "return 'a'"), (SurfaceVerdict::Changed, true));
    assert_eq!(edited("return []", noted), (SurfaceVerdict::Changed, true));
}

/// Cost: an edit is compared with the build before it by working out both, so
/// each sub more of the file costs the same however many it has, though each
/// calls the one before it and writes a slot the next one reads. 84 questions
/// a sub, 42 for each build.
#[test]
fn comparing_an_edit_costs_each_sub_the_same() {
    let work = |subs: usize| {
        let file = |first: &str| {
            let chain: String = (1..subs)
                .map(|i| format!("sub s{i} {{ my $s = shift; $s->{{k{i}}} = $s->{{k{p}}}; return $s->s{p}($_[0]) }}\n", p = i - 1))
                .collect();
            Arc::new(build_fa(&format!("package P;\nsub new {{ bless {{}}, shift }}\nsub s0 {{ my $s = shift; $s->{{k0}} = {first}; return 1 }}\n{chain}1;\n")))
        };
        let path = PathBuf::from("/fake/cost/P.pm");
        let idx = ModuleIndex::new_for_test();
        let _ = idx.register_workspace_resident(path.clone(), file("1"));
        let edited = file("'a'");
        let before = crate::model::witnesses::query_rec_bodies();
        let verdict = idx.register_workspace_resident(path, edited).verdict;
        assert_eq!(verdict, crate::model::surface::SurfaceVerdict::Changed);
        crate::model::witnesses::query_rec_bodies() - before
    };
    let (few, some, many) = (work(4), work(8), work(16));
    assert_eq!((some - few, many - some), (4 * 82, 8 * 82));
}

/// didClose reconcile: consumers flip back to the indexed disk copy, so
/// `mark_doc_closed` re-records it (Changed when the buffer died with an
/// unsaved contract change) and background writes own the record again.
#[test]
fn close_reconciles_the_disk_record() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::SurfaceVerdict;
    let idx = ModuleIndex::new_for_test();
    let path = PathBuf::from("/fake/prov/Gadget.pm");
    let disk = build_fa("package Gadget;\nsub base { 1 }\n1;\n");
    let buffer = build_fa("package Gadget;\nsub base { 1 }\nsub unsaved { 2 }\n1;\n");

    // The indexed disk copy. The doc opens first, but the open-doc lane has
    // recorded nothing yet, so the registration's Background write LANDS —
    // suppression protects an open-doc baseline and there is none to protect.
    idx.mark_doc_open(&path);
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(disk));
    // Open-doc record: the buffer's unsaved contract change, against the disk
    // state the registration just recorded. Changed, and truthfully so — the
    // buffer really does differ from disk. This read FirstSeen while a
    // Background write on a never-recorded open path was suppressed, which is
    // the same window that left an open file declaring no dependencies.
    assert_eq!(
        idx.record_and_dirty(&path, &buffer, SurfaceWrite::OpenDoc).verdict,
        SurfaceVerdict::Changed
    );

    // Close: reconcile against the registered disk copy.
    let sd = idx.mark_doc_closed(&path).reconcile(&idx).expect("indexed copy exists");
    assert_eq!(
        sd.verdict,
        SurfaceVerdict::Changed,
        "buffer died with an unsaved contract change — the flip to disk is Changed"
    );
    // Background writers own the record again: re-recording disk is Unchanged.
    assert_eq!(
        idx.record_and_dirty(&path, &build_fa("package Gadget;\nsub base { 1 }\n1;\n"), SurfaceWrite::Background)
            .verdict,
        SurfaceVerdict::Unchanged
    );
}

/// An edit's surface is worked out off the store lock, so the file can close
/// before it lands. The record stays the disk copy's.
#[test]
fn a_buffer_surface_that_lands_after_the_close_is_dropped() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::SurfaceVerdict;
    let idx = ModuleIndex::new_for_test();
    let path = PathBuf::from("/fake/prov/Late.pm");
    let disk = || build_fa("package Late;\nsub base { 1 }\n1;\n");
    idx.mark_doc_open(&path);
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(disk()));
    idx.mark_doc_closed(&path).reconcile(&idx);

    let buffer = build_fa("package Late;\nsub base { 1 }\nsub unsaved { 2 }\n1;\n");
    let late = idx.record_and_dirty(&path, &buffer, SurfaceWrite::OpenDoc);
    assert_eq!((late.verdict, late.dirty.is_empty()), (SurfaceVerdict::Unchanged, true));
    assert_eq!(idx.record_and_dirty(&path, &disk(), SurfaceWrite::Background).verdict, SurfaceVerdict::Unchanged);
}

/// The disk copy is read after the close, off the message loop, so the file
/// can be open again by then. The buffer keeps its record.
#[test]
fn a_reopened_file_keeps_its_record_through_the_close_before_it() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::SurfaceVerdict;
    let idx = ModuleIndex::new_for_test();
    let path = PathBuf::from("/fake/prov/Again.pm");
    let buffer = build_fa("package Again;\nsub base { 1 }\nsub unsaved { 2 }\n1;\n");
    idx.mark_doc_open(&path);
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(build_fa("package Again;\nsub base { 1 }\n1;\n")));

    let closed = idx.mark_doc_closed(&path);
    idx.mark_doc_open(&path);
    let _ = idx.record_and_dirty(&path, &buffer, SurfaceWrite::OpenDoc);
    closed.reconcile(&idx);

    // The next edit is compared with the buffer's record, so it reads as a
    // change; compared with nothing it would be dropped.
    let edited = build_fa("package Again;\nsub base { 1 }\nsub renamed { 2 }\n1;\n");
    assert_eq!(idx.record_and_dirty(&path, &edited, SurfaceWrite::OpenDoc).verdict, SurfaceVerdict::Changed);
    assert_eq!(idx.record_and_dirty(&path, &edited, SurfaceWrite::OpenDoc).verdict, SurfaceVerdict::Unchanged);
}

/// D2 drift pin: a plugin-carrying module resolved VIA THE RESOLVER THREAD
/// feeds `loader_config_shapes` exactly like a direct `insert_cache` — both
/// route through `IndexCore::insert_resolved`, whose projections run on the
/// WHOLE analysis before the registration-owned strip drops the bag. The
/// prior thread path fed `edges` only, so an @INC-resolved loader's config
/// shape never reached `for_each_loader_shape` (the enrichment read that
/// types `$conf` in the plugin's `register`).
#[test]
fn thread_path_resolution_feeds_loader_config_shapes() {
    use crate::model::file_analysis::CrossFileLookup;
    let dir = std::env::temp_dir().join(format!(
        "qx-thread-shapes-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("lib/My")).unwrap();
    std::fs::write(
        dir.join("lib/My/App.pm"),
        "package My::App;\nuse Mojolicious::Lite;\nplugin 'GenericCoApp', { minion => 1, redis => 'r' };\n1;\n",
    )
    .unwrap();

    let idx = ModuleIndex::new_for_test();
    // file:// spelling — the thread's project-lib discovery strips the
    // scheme to find `lib/`.
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(&dir)));
    idx.request(crate::build::dependency_map::Ask::Name("My::App".to_string()));
    assert!(
        idx.wait_resolved("My::App", std::time::Duration::from_secs(30)),
        "resolver thread should resolve the project-lib module",
    );

    let mut shapes: Vec<String> = Vec::new();
    idx.for_each_loader_shape(&mut |name, _, _| shapes.push(name.to_string()));
    assert!(
        shapes.iter().any(|n| n == "GenericCoApp"),
        "thread-path resolution must feed loader_config_shapes; got {shapes:?}",
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Tripwire for the enrichment-key memo: every writer that mutates the
/// key's read set (registration gens, freshness records/removes, cache
/// slots, loader shapes) must move `enrichment_epoch()`, or the memo
/// serves a stale key — silent wrong cross-file answers, not slowness.
/// A new mutation path that fails this test needs a bump at its owning
/// choke point (`gen_counter` mint, `FreshnessIndex` write, or
/// `note_shape_change`), never a call-site bump.
#[test]
fn enrichment_epoch_moves_on_every_writer() {
    let idx = ModuleIndex::new_for_test();
    let mut last = idx.enrichment_epoch();
    let mut expect_move = |idx: &ModuleIndex, what: &str| {
        let now = idx.enrichment_epoch();
        assert!(now > last, "{what} must move the enrichment epoch");
        last = now;
    };

    // 1. Workspace registration front door (gen mint + surface record).
    let a = parse_source_to_cached("package EpochA;\nsub go { 1 }\n1;\n", "EpochA");
    idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));
    expect_move(&idx, "register_workspace_module");

    // 2. @INC/CLI cache insertion (insert_resolved).
    let b = parse_source_to_cached("package EpochB;\nsub b { 2 }\n1;\n", "EpochB");
    idx.insert_cache("EpochB", Some(Arc::clone(&b)));
    expect_move(&idx, "insert_cache");

    // 3. A CHANGED surface record (freshness write).
    let a2 = build_fa("package EpochA;\nsub go { 1 }\nsub extra { 3 }\n1;\n");
    idx.record_and_dirty(&a.path, &a2, SurfaceWrite::Background);
    expect_move(&idx, "record_and_dirty (Changed)");

    // 4. Loader-shape rewrite.
    idx.record_workspace_projections(&a.path, &a.analysis);
    expect_move(&idx, "record_workspace_projections");

    // 5. Surface removal (file deleted).
    idx.remove_surface(&a.path);
    expect_move(&idx, "remove_surface");

    // 6. Workspace unregistration (cache-slot drop).
    idx.unregister_workspace_path(&a.path);
    expect_move(&idx, "unregister_workspace_path");

    // 7. Pack-file unregistration (cache-slot survivor re-pick).
    idx.unregister_file(&b.path);
    expect_move(&idx, "unregister_file");
}

/// The memo itself: identical epoch → the key is served from the memo
/// (same value); any writer between consults → recompute. Guards the
/// read-epoch-BEFORE-walk ordering too (a mid-walk mutation may store a
/// mixed key, but only under the pre-mutation epoch).
#[test]
fn enrichment_key_memo_serves_stable_then_invalidates() {
    let idx = ModuleIndex::new_for_test();
    let consumer = parse_source_to_cached(
        "package MemoApp;\nuse Memo::Dep 'make';\nsub go { my $x = make(); return $x }\n1;\n",
        "MemoApp",
    );
    idx.register_workspace_module(consumer.path.to_path_buf(), Arc::clone(&consumer.analysis));
    let dep = parse_source_to_cached(
        "package Memo::Dep;\nour @EXPORT_OK = ('make');\nsub make { return bless {}, 'M1' }\n1;\n",
        "Memo::Dep",
    );
    idx.insert_cache("Memo::Dep", Some(dep));

    let k1 = idx.enrichment_key_memoized(&consumer);
    let k1b = idx.enrichment_key_memoized(&consumer);
    assert_eq!(k1, k1b, "stable epoch: memoized key is identical");

    // A dep re-resolve must invalidate the memo AND change the key.
    let dep2 = parse_source_to_cached(
        "package Memo::Dep;\nour @EXPORT_OK = ('make');\nsub make { return bless {}, 'M2' }\n1;\n",
        "Memo::Dep",
    );
    idx.insert_cache("Memo::Dep", Some(dep2));
    let k2 = idx.enrichment_key_memoized(&consumer);
    assert_ne!(k1, k2, "dep re-resolve must move the memoized key");
}

/// The batch-fire convergence guarantee: every drained batch that resolved
/// at least one module ends with an `on_resolved` fire, so once the queue
/// drains the diagnostics refresh has fired AFTER the last resolution and
/// open docs converge. Guards against a regression (fixed-size batches,
/// timer-only fires) that would leave a trailing partial batch's
/// resolutions unpublished. Three sequential resolves force three separate
/// batches; each must be followed by its own fire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolver_fires_refresh_after_every_drained_batch() {
    use tower_lsp::lsp_types::{InitializeParams, InitializeResult};
    use tower_lsp::{jsonrpc, LanguageServer, LspService};
    struct Stub;
    #[tower_lsp::async_trait]
    impl LanguageServer for Stub {
        async fn initialize(
            &self,
            _: InitializeParams,
        ) -> jsonrpc::Result<InitializeResult> {
            Ok(InitializeResult::default())
        }
        async fn shutdown(&self) -> jsonrpc::Result<()> {
            Ok(())
        }
    }
    let (client_tx, client_rx) = std::sync::mpsc::channel();
    let (_service, _socket) = LspService::new(move |client: tower_lsp::Client| {
        client_tx.send(client.clone()).unwrap();
        Stub
    });
    let client = client_rx.recv().unwrap();

    let fires = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fires_cb = Arc::clone(&fires);
    let idx = ModuleIndex::new(client, move || {
        fires_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    // Project-local lib with three modules; no cpanfile, so the resolver
    // sends no progress traffic over the unread socket.
    let dir = std::env::temp_dir().join(format!(
        "qx-batch-fire-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("lib/Batch")).unwrap();
    for m in ["A", "B", "C"] {
        std::fs::write(
            dir.join(format!("lib/Batch/{m}.pm")),
            format!("package Batch::{m};\nsub go {{ 1 }}\n1;\n"),
        )
        .unwrap();
    }
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(&dir)));

    for name in ["Batch::A", "Batch::B", "Batch::C"] {
        let before = fires.load(std::sync::atomic::Ordering::SeqCst);
        idx.request(crate::build::dependency_map::Ask::Name(name.to_string()));
        assert!(
            idx.wait_resolved(name, std::time::Duration::from_secs(30)),
            "{name} should resolve from the project lib"
        );
        // The fire lands right after the batch loop's last module; give the
        // thread a moment to reach it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while fires.load(std::sync::atomic::Ordering::SeqCst) <= before
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            fires.load(std::sync::atomic::Ordering::SeqCst) > before,
            "queue drained after {name} but no diagnostics refresh fired"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Perl package identity: name → MANY files (the candidate relation) ----

/// A multi-package `.pm` is ordinary Perl: EVERY declared package must be
/// reachable by name, not just the first (`package_names`, not a
/// first-package key).
#[test]
fn second_package_in_file_is_reachable_by_name() {
    let idx = ModuleIndex::new_for_test();
    let fa = build_fa(
        "package Alpha::First;\nsub one { 1 }\npackage Alpha::Second;\nsub two { 2 }\n1;\n",
    );
    let path = PathBuf::from("/fake/pkgid/Alpha.pm");
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(fa));
    for name in ["Alpha::First", "Alpha::Second"] {
        let cm = idx.get_cached(name, Acquire::Land).unwrap_or_else(|| panic!("{name} unreachable"));
        assert_eq!(cm.path, crate::util::canonical_path::CanonicalPath::resolve(&path));
        assert!(idx.is_workspace_module(name), "{name} not marked workspace");
    }
    // The reverse index sees the second package's sub too.
    assert!(!idx.modules_with_symbol("two").is_empty());
}

/// Two files reopening one package: the cache winner is decided by the
/// candidate SET (smallest path), never by arrival order, and the candidate
/// table keeps both files either way.
#[test]
fn same_package_two_files_is_order_independent() {
    use crate::model::file_analysis::CrossFileLookup;
    let src_a = "package Shared::Thing;\nsub from_alpha { 1 }\n1;\n";
    let src_b = "package Shared::Thing;\nsub from_beta { 3 }\n1;\n";
    let pa = PathBuf::from("/fake/pkgid/Alpha.pm");
    let pb = PathBuf::from("/fake/pkgid/Beta.pm");
    let mut winners = Vec::new();
    for order in [[(&pa, src_a), (&pb, src_b)], [(&pb, src_b), (&pa, src_a)]] {
        let idx = ModuleIndex::new_for_test();
        for (path, src) in order {
            let _ = idx.register_workspace_resident(path.clone(), Arc::new(build_fa(src)));
        }
        let cands = idx.def_candidates("Shared::Thing", Acquire::Land);
        let mut paths: Vec<_> = cands.iter().map(|c| c.path.clone()).collect();
        paths.sort();
        assert_eq!(paths, vec![crate::util::canonical_path::CanonicalPath::resolve(&pa), crate::util::canonical_path::CanonicalPath::resolve(&pb)], "both files stay candidates");
        winners.push(idx.get_cached("Shared::Thing", Acquire::Land).expect("winner").path.clone());
    }
    assert_eq!(winners[0], winners[1], "winner must not depend on registration order");
    assert_eq!(winners[0], crate::util::canonical_path::CanonicalPath::resolve(&pa), "smallest-path tie-break");
}

fn register_stripped(idx: &ModuleIndex, path: PathBuf, fa: crate::model::file_analysis::FileAnalysis) {
    let surface = crate::model::surface::Surface::project(&fa);
    let _ = idx.register_workspace_stripping(path, fa, crate::model::file_analysis::Residency::Skeleton, surface);
}

/// Re-registering one file must not wipe a same-named sibling's edges
/// (a purge by name alone would drop the loser's contributions).
/// The sibling here is SYMBOL-EVICTED, so the re-feed exercises the
/// path-keyed name-record replay, not a live symbol scan.
#[test]
fn reregistering_one_file_keeps_evicted_sibling_edges() {
    let idx = ModuleIndex::new_for_test();
    let src_a = "package Shared::Thing;\nsub from_alpha { 1 }\n1;\n";
    let src_b = "package Shared::Thing;\nsub from_beta { 3 }\n1;\n";
    let pa = PathBuf::from("/fake/pkgid/Alpha.pm");
    let pb = PathBuf::from("/fake/pkgid/Beta.pm");
    // The sibling registers through the stripping door: its resident copy
    // has NO symbols, only the pre-strip name record.
    register_stripped(&idx, pb.clone(), build_fa(src_b));
    let _ = idx.register_workspace_resident(pa.clone(), Arc::new(build_fa(src_a)));
    assert!(!idx.modules_with_symbol("from_beta").is_empty(), "sibling edges fed");
    // Re-register the whole file; the evicted sibling's names must replay.
    let _ = idx.register_workspace_resident(pa.clone(), Arc::new(build_fa(src_a)));
    assert!(
        !idx.modules_with_symbol("from_beta").is_empty(),
        "re-registering Alpha.pm wiped the evicted sibling's name edges"
    );
    assert!(!idx.modules_with_symbol("from_alpha").is_empty());
}

/// A package reopened in three files: all three stay candidates; removing
/// one re-picks deterministically among survivors; removing all empties the
/// slot and the workspace mark.
#[test]
fn package_reopened_in_three_files_unregisters_cleanly() {
    use crate::model::file_analysis::CrossFileLookup;
    let idx = ModuleIndex::new_for_test();
    let paths: Vec<PathBuf> = ["A", "B", "C"]
        .iter()
        .map(|n| PathBuf::from(format!("/fake/pkgid3/{n}.pm")))
        .collect();
    for (i, p) in paths.iter().enumerate() {
        let src = format!("package Tri::Pod;\nsub sub{i} {{ {i} }}\n1;\n");
        let _ = idx.register_workspace_resident(p.clone(), Arc::new(build_fa(&src)));
    }
    assert_eq!(idx.def_candidates("Tri::Pod", Acquire::Land).len(), 3);
    assert_eq!(idx.get_cached("Tri::Pod", Acquire::Land).unwrap().path, crate::util::canonical_path::CanonicalPath::resolve(&paths[0]));

    // Removing the WINNER re-picks the next-smallest path.
    idx.unregister_workspace_path(&paths[0]);
    assert_eq!(idx.def_candidates("Tri::Pod", Acquire::Land).len(), 2);
    assert_eq!(idx.get_cached("Tri::Pod", Acquire::Land).unwrap().path, crate::util::canonical_path::CanonicalPath::resolve(&paths[1]));
    // The departed file's sub left the reverse index; survivors' stayed.
    assert!(idx.modules_with_symbol("sub0").is_empty());
    assert!(!idx.modules_with_symbol("sub2").is_empty());

    idx.unregister_workspace_path(&paths[1]);
    idx.unregister_workspace_path(&paths[2]);
    assert!(idx.get_cached("Tri::Pod", Acquire::Land).is_none(), "no survivors: slot removed");
    assert!(!idx.is_workspace_module("Tri::Pod"));
}

/// An edit that drops a package must shed its name registrations (the
/// adopt path diffs the per-path record, the Perl twin of
/// `edit_swap_drops_names_the_new_version_lost`).
#[test]
fn reregister_sheds_dropped_package_names() {
    let idx = ModuleIndex::new_for_test();
    let path = PathBuf::from("/fake/pkgid/Edit.pm");
    let v1 = build_fa("package Keep::Me;\nsub k { 1 }\npackage Drop::Me;\nsub d { 2 }\n1;\n");
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(v1));
    assert!(idx.get_cached("Drop::Me", Acquire::Land).is_some());
    let v2 = build_fa("package Keep::Me;\nsub k { 1 }\n1;\n");
    let _ = idx.register_workspace_resident(path.clone(), Arc::new(v2));
    assert!(idx.get_cached("Drop::Me", Acquire::Land).is_none(), "dropped package lingers");
    assert!(!idx.is_workspace_module("Drop::Me"));
    assert!(idx.get_cached("Keep::Me", Acquire::Land).is_some());
}

// ---- Reverse-index bucket contracts ----
//
// The failure mode of all of these is a silent wrong answer: a dropped edge,
// or a stale one that outlives its file.

#[test]
fn a_bucket_lists_a_module_once_until_its_last_file_leaves() {
    use crate::index::module_index::ModuleBucket;
    // 3 stays a list, 200 becomes a tree: `new`, declared by every module of
    // a workspace, lives far past the switch.
    for n in [3, 200] {
        let mut b = ModuleBucket::default();
        for i in (0..n).rev() {
            b.add(&format!("M{i:03}"));
        }
        b.add("M001");
        let all: Vec<String> = (0..n).map(|i| format!("M{i:03}")).collect();
        assert_eq!(b.to_vec(), all, "each once, in name order");
        assert_eq!((b.files("M001"), b.files("M002")), (2, 1));
        b.remove("M001");
        assert!(b.contains("M001"), "its other file still says so");
        b.remove("M001");
        assert!(!b.contains("M001"));
        b.remove("M001");
        b.add("M001");
        assert_eq!(b.files("M001"), 1, "a removal of nothing owes nothing");
        for m in &all {
            b.remove(m);
        }
        assert!(b.is_empty());
    }
}

#[test]
fn a_pack_class_s_edges_are_the_last_ones_its_file_said() {
    use crate::index::module_index::ModuleEdgeIndexes;
    let edges = ModuleEdgeIndexes::new();
    let path = PathBuf::from("/fake/a.cpp");
    edges.file_pack_class("Impl", &path, &["Base".to_string()], &["Primary"]);
    assert_eq!(edges.children_of("Base"), ["Impl"]);
    assert_eq!(edges.specs_for("Primary"), ["Impl"]);
    edges.file_pack_class("Impl", &path, &["Other".to_string()], &[]);
    assert!(edges.children_of("Base").is_empty() && edges.specs_for("Primary").is_empty());
    assert_eq!(edges.children_of("Other"), ["Impl"]);
    edges.retract("Never::Filed", &path);
    edges.retract("Impl", &PathBuf::from("/fake/b.cpp"));
    assert_eq!(edges.children_of("Other"), ["Impl"], "another name's or file's departure is not this one's");
    edges.retract("Impl", &path);
    assert!(edges.snapshot().is_empty(), "{:?}", edges.snapshot());
}

/// A file of many packages (an XS-declarations file lists a thousand) holds
/// each name once, under the package that says it. What no package of the
/// file owns goes under the first: one name is enough to reach the file.
#[test]
fn a_project_file_s_edges_are_filed_under_the_package_that_says_them() {
    let src = "package A;\nour @ISA = ('Base::A');\nour @EXPORT_OK = ('shown');\nsub a1 {}\nsub shared {}\n\
               package B;\nour @ISA = ('Base::B');\nsub shared {}\nsub b1 {}\n*{'Else::put'} = sub { 1 };\n1;\n";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(PathBuf::from("/tmp/perl_lsp_filed_AB.pm"), Arc::new(build_fa(src)));
    assert_eq!(idx.modules_with_symbol("a1"), ["A"]);
    assert_eq!(idx.modules_with_symbol("b1"), ["B"]);
    assert_eq!(idx.modules_with_symbol("shared"), ["A", "B"]);
    assert_eq!(idx.modules_with_parent("Base::A"), ["A"]);
    assert_eq!(idx.modules_with_parent("Base::B"), ["B"]);
    assert_eq!(idx.modules_providing_package("B"), ["B"]);
    assert_eq!(idx.modules_providing_package("Else"), ["A"]);
    assert_eq!(idx.modules_with_symbol("shown"), ["A"]);
    // The export list is the file's, whichever package a caller `use`s.
    assert_eq!(idx.find_exporters("shown"), ["A", "B"]);

    // A dependency is reached by the one name the map placed it under.
    let dep = ModuleIndex::new_for_test();
    dep.insert_cache("A", Some(parse_source_to_cached(src, "A")));
    assert_eq!(dep.modules_with_symbol("b1"), ["A"]);
    assert_eq!(dep.modules_with_parent("Base::B"), ["A"]);
    assert_eq!(dep.find_exporters("shown"), ["A"]);
}

#[test]
fn a_file_that_leaves_a_package_takes_only_its_own_edges() {
    let idx = ModuleIndex::new_for_test();
    let (a, b) = (PathBuf::from("/tmp/perl_lsp_leave_a.pm"), PathBuf::from("/tmp/perl_lsp_leave_b.pm"));
    idx.register_workspace_module(a.clone(), Arc::new(build_fa("package Shop;\nsub both {}\nsub only_a {}\n1;\n")));
    idx.register_workspace_module(b.clone(), Arc::new(build_fa("package Shop;\nsub both {}\nsub only_b {}\n1;\n")));
    let shop = |idx: &ModuleIndex| ["both", "only_a", "only_b"].map(|n| idx.modules_with_symbol(n) == ["Shop"]);
    let slot = |idx: &ModuleIndex| idx.module_path_cached("Shop").map(|p| p.as_path().to_path_buf());
    assert_eq!(shop(&idx), [true, true, true]);
    assert_eq!(slot(&idx), Some(a.clone()), "the smaller path wins the name");

    // Edited out of the package, then back in without its own sub.
    idx.register_workspace_module(a.clone(), Arc::new(build_fa("package Elsewhere;\nsub both {}\n1;\n")));
    assert_eq!(shop(&idx), [false, false, true], "`both` is Elsewhere's too now");
    assert_eq!(idx.modules_with_symbol("both"), ["Elsewhere", "Shop"]);
    assert_eq!(slot(&idx), Some(b.clone()));
    idx.register_workspace_module(a.clone(), Arc::new(build_fa("package Shop;\nsub both {}\n1;\n")));
    assert_eq!(shop(&idx), [true, false, true]);
    assert_eq!(slot(&idx), Some(a.clone()));

    idx.unregister_workspace_path(&a);
    assert_eq!(shop(&idx), [true, false, true]);
    assert_eq!(slot(&idx), Some(b.clone()));
    idx.unregister_workspace_path(&b);
    assert_eq!(shop(&idx), [false, false, false]);
    assert_eq!(slot(&idx), None);
}

// ---- the resolution session (docs/adr/resolution-session.md) ----

/// One backward walk asks the same cross-file question at every call site.
/// Without the session each ask re-derives the whole `Member`
/// lattice; with it the candidate's contribution is derived ONCE and the
/// answer must not move. Both halves are asserted here — a memo whose
/// failure mode is a wrong answer needs the answer pinned, not just the
/// consult count.
#[test]
fn a_session_derives_a_cross_file_answer_once_and_answers_the_same() {
    use crate::model::witnesses::ResolutionSession;
    let provider = parse_source_to_cached(
        "package Prov;\nsub make { return bless {}, 'Res' }\n1;\n",
        "Prov",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached(
        "package Caller;\nuse Prov;\nsub go { my $r = Prov->make(); return $r }\n1;\n",
        "Caller",
    );
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;

    let ask = || {
        caller
            .analysis
            .find_method_return_type("Prov", "make", Some(lookup), None)
            .and_then(|t| t.class_name().map(|s| s.to_string()))
    };

    let unsessioned: Vec<_> = (0..8).map(|_| ask()).collect();
    assert_eq!(
        unsessioned[0].as_deref(),
        Some("Res"),
        "fixture must resolve cross-file, or the test proves nothing"
    );

    let sessioned: Vec<_> = {
        let _s = ResolutionSession::enter(Some(lookup));
        let answers: Vec<_> = (0..8).map(|_| ask()).collect();
        let stats = ResolutionSession::stats().expect("session is open");
        assert_eq!(
            stats.consults, 1,
            "8 identical asks must consult the provider once, not eight times"
        );
        assert_eq!(stats.hits, 7, "the other seven ride the memo");
        answers
    };
    assert_eq!(sessioned, unsessioned, "the memo changed an answer");

    // And the memo is scoped to the walk: outside it, consults resume.
    assert!(ResolutionSession::stats().is_none());
    assert_eq!(ask(), unsessioned[0]);
}

/// A remembered candidate answer stands for the consult it replaces, so it
/// hands the asker the binders that consult read: an answer served from the
/// memo names the receiver it was derived from exactly as the first one did.
#[test]
fn a_remembered_candidate_answer_reads_what_its_consult_read() {
    use crate::model::witnesses::{
        Binders, CallArgs, ReducerQuery, ReducerRegistry, ResolutionSession, WitnessAttachment,
    };
    use crate::model::file_analysis::InferredType;
    let provider = parse_source_to_cached(
        "package Prov;\nsub me { my $self = shift; return $self }\n1;\n",
        "Prov",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached("package Kid;\nuse Prov;\nour @ISA = ('Prov');\n1;\n", "Kid");
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let fa = &caller.analysis;

    let ask = || {
        let ctx = fa.bag_context(Some(lookup));
        let att = WitnessAttachment::returns_of("Prov".to_string(), "me".to_string());
        let q = ReducerQuery::new(&att, Some(&ctx))
            .with_receiver(Some(InferredType::ClassName("Kid".into())))
            .with_args(CallArgs::passed(Vec::new(), crate::model::witnesses::ArgCount::NoCall));
        let (value, effect) = ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q);
        (format!("{value:?}"), effect.reads)
    };

    let _s = ResolutionSession::enter(Some(lookup));
    let (first, first_reads) = ask();
    let (again, again_reads) = ask();
    let stats = ResolutionSession::stats().expect("session is open");
    assert_eq!(stats.consults, 1, "the second ask must ride the memo, or the test proves nothing");
    // `$self` is the receiver the call passed.
    assert!(first.contains("Kid"), "control: the provider answered; got {first}");
    assert_eq!(again, first);
    assert!(first_reads.contains(Binders::RECEIVER), "read {first_reads:?}");
    assert_eq!(again_reads, first_reads, "the memo hit dropped the consult's reads");
}

/// The memo rides `resolution_epoch`. A registration moves it, so a
/// remembered answer never survives the index change that could invalidate
/// it — over-invalidation is the safe direction.
#[test]
fn a_session_memo_drops_when_the_index_moves() {
    use crate::model::witnesses::ResolutionSession;
    let provider = parse_source_to_cached(
        "package Prov;\nsub make { return bless {}, 'Res' }\n1;\n",
        "Prov",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached("package Caller;\nuse Prov;\n1;\n", "Caller");
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let ask = || {
        caller
            .analysis
            .find_method_return_type("Prov", "make", Some(lookup), None)
            .and_then(|t| t.class_name().map(|s| s.to_string()))
    };

    let _s = ResolutionSession::enter(Some(lookup));
    assert_eq!(ask().as_deref(), Some("Res"));
    assert_eq!(ask().as_deref(), Some("Res"));
    assert_eq!(ResolutionSession::stats().unwrap().consults, 1);

    let other = parse_source_to_cached("package Other;\nsub o { 1 }\n1;\n", "Other");
    idx.register_workspace_module(other.path.to_path_buf(), Arc::clone(&other.analysis));

    assert_eq!(ask().as_deref(), Some("Res"), "answer survives the drop");
    assert_eq!(
        ResolutionSession::stats().unwrap().consults,
        2,
        "an index mutation must invalidate the remembered answer"
    );
}

/// A question asked in a session apart is worked out there, whatever the open
/// session remembers, and leaves that one as it was.
#[test]
fn a_session_apart_hears_nothing_asked_outside_it() {
    use crate::model::witnesses::ResolutionSession;
    let provider = parse_source_to_cached("package Prov;\nsub make { return bless {}, 'Res' }\n1;\n", "Prov");
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached("package Caller;\nuse Prov;\n1;\n", "Caller");
    let ask = || caller.analysis.find_method_return_type("Prov", "make", Some(&idx), None).is_some();
    let worked_out = || ResolutionSession::stats().unwrap().consults;

    let _s = ResolutionSession::enter(Some(&idx));
    assert!(ask());
    assert_eq!(worked_out(), 1);
    assert_eq!(ResolutionSession::apart(&idx, || (ask(), worked_out())), (true, 1));
    assert!(ask());
    assert_eq!(worked_out(), 1, "remembered by the open session still");
}

/// An answer read partly before an index mutation and partly after belongs to
/// no index state, so it is not kept: the next ask works it out afresh.
#[test]
fn a_session_keeps_no_answer_begun_before_the_index_moved() {
    use crate::model::file_analysis::{CrossFileLookup, ReceiverClasses, ReceiverSource};
    use crate::model::witnesses::{AsOf, ResolutionSession};
    let idx = ModuleIndex::new_for_test();
    let lookup: &dyn CrossFileLookup = &idx;
    let answer = |class: &str| ([class.to_string()].into_iter().collect::<ReceiverClasses>(), ReceiverSource::Stated);
    let _s = ResolutionSession::enter_with_receivers(lookup);

    let began = AsOf::now(lookup);
    let other = parse_source_to_cached("package Other;\nsub o { 1 }\n1;\n", "Other");
    idx.register_workspace_module(other.path.to_path_buf(), Arc::clone(&other.analysis));
    ResolutionSession::remember_receiver(lookup, 1, 0, began, &answer("Torn"));
    assert_eq!(ResolutionSession::receiver_answer(lookup, 1, 0), None);

    ResolutionSession::remember_receiver(lookup, 1, 0, AsOf::now(lookup), &answer("Whole"));
    assert_eq!(ResolutionSession::receiver_answer(lookup, 1, 0), Some(answer("Whole")));
}

/// Even memoized, some query at some scale outruns any bound. The budget
/// makes that case DEGRADE — a marked-incomplete answer, promptly — rather
/// than run forever. Zero fuel is the extreme: every cross-file consult is
/// refused, the walk still terminates and still answers what it can.
#[test]
fn an_exhausted_consult_budget_degrades_instead_of_running_forever() {
    use crate::model::witnesses::ResolutionSession;
    let provider = parse_source_to_cached(
        "package Prov;\nsub make { return bless {}, 'Res' }\n1;\n",
        "Prov",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached("package Caller;\nuse Prov;\n1;\n", "Caller");
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;

    let _s = ResolutionSession::enter_with_budget(Some(lookup), 0);
    let answer = caller
        .analysis
        .find_method_return_type("Prov", "make", Some(lookup), None);
    assert!(answer.is_none(), "no budget ⇒ no cross-file answer");
    assert!(
        ResolutionSession::degraded(),
        "and the walk must SAY it under-answered"
    );
}

/// An answer a walk out of budget made short of a consult is that walk's
/// alone: a later question of the same walk reads it, since the budget stays
/// spent and walking again is refused the same consult; the next walk, with
/// budget, asks again in place of reading it from the memo the two share.
#[test]
fn an_answer_refused_a_consult_is_not_remembered_past_its_walk() {
    use crate::model::witnesses::{FoldMemoScope, ResolutionSession};
    let provider = parse_source_to_cached(
        "package Prov;\nsub make { return bless {}, 'Res' }\n1;\n",
        "Prov",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached(
        "package Caller;\nuse Prov;\nsub wrap { return Prov->make }\n1;\n",
        "Caller",
    );
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let _memo = FoldMemoScope::for_pass(&caller.analysis.witnesses, Some(lookup));
    let ask = || {
        caller
            .analysis
            .find_method_return_type("Caller", "wrap", Some(lookup), None)
            .and_then(|t| t.class_name().map(str::to_string))
    };
    {
        let _s = ResolutionSession::enter_with_budget(Some(lookup), 0);
        assert_eq!(ask(), None, "no budget: no cross-file answer");
        let walked = crate::model::witnesses::query_rec_bodies();
        assert_eq!(ask(), None);
        assert_eq!(crate::model::witnesses::query_rec_bodies(), walked, "the walk stays out of budget, so it asks once");
        let wrap = crate::model::witnesses::WitnessAttachment::returns_of("Caller", "wrap");
        assert_eq!(crate::model::witnesses::fold_memo_entries(&wrap), 1, "an answer short of a consult is filed for its walk");
        let refusals = || ResolutionSession::stats().unwrap().refusals;
        let walked = refusals();
        assert_eq!(ask(), None);
        assert_eq!(refusals(), walked, "asked again in the same walk, it is read and not walked");
    }
    let _s = ResolutionSession::enter(Some(lookup));
    assert_eq!(ask().as_deref(), Some("Res"), "a walk with budget asks again");
}

/// The ladder, proved over EVERY inhabitant of the type.
///
/// The hazard this replaces was `evict_axes(strip_bag, strip_rows)`: four
/// spellings for three states, and the fourth — rows dropped, bag kept —
/// was prevented only by no production site passing it. It is not a crash
/// if someone does. `bag_present` returns a copy whose symbols were
/// evicted, and a consumer that reads both (cross-file import enrichment
/// walks `symbols` off a bag view) reads absence-by-eviction as
/// absence-in-fact: a silently smaller answer.
///
/// `Residency` has no spelling for it, so this asserts the property that
/// makes the bag-then-symbols reads correct BY CONSTRUCTION rather than by
/// audit: **dropping the rows always drops the bag**, i.e. bag present
/// implies rows present.
///
/// A `trybuild` compile-fail case would show one bad line failing to
/// compile; enumerating the variants proves the invariant for the whole
/// domain, needs no extra dependency, and runs on every `cargo test`.
#[test]
fn an_evicted_copy_still_answers_its_export_surface() {
    use crate::model::file_analysis::Residency;
    // What a module exports is asked of the RESIDENT copy (`exports_of`), so
    // it costs no rehydrate. That is only sound while the export surface
    // survives the strip: if eviction ever took `export`/`export_ok`/
    // `export_lookup` with it, every candidate would answer "exports nothing",
    // and imports would quietly stop resolving — no panic, no error.
    let src = "package Widget;\nour @EXPORT = ('make');\nour @EXPORT_OK = ('helper');\n\
               sub make { my $c = shift; return bless {}, $c; }\nsub helper { return 1 }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");
    assert!(
        full.analysis.exports_name("make") && full.analysis.exports_name("helper"),
        "fixture must export both names before eviction"
    );

    for level in [Residency::Whole, Residency::RowsOnly, Residency::Skeleton] {
        let mut fa = (*full.analysis).clone();
        fa.evict_to(level);
        assert!(
            fa.exports_name("make"),
            "@EXPORT name unreachable at {level:?} — the chase's resident gate \
             would skip this provider and lose its imported types"
        );
        assert!(
            fa.exports_name("helper"),
            "@EXPORT_OK name unreachable at {level:?} — same silent loss"
        );
        assert!(
            !fa.exports_name("never_exported"),
            "the gate must stay an over-approximation, not answer true for everything"
        );
    }
}

#[test]
fn residency_is_a_ladder_so_a_bag_view_always_carries_its_rows() {
    use crate::model::file_analysis::Residency;
    let src = "package Widget;\nsub make { my $c = shift; return bless {}, $c; }\n1;\n";
    let full = parse_source_to_cached(src, "Widget");

    // EVERY level the type can express. A new variant added without a case
    // here fails to compile on the match below, not silently at runtime.
    for level in [Residency::Whole, Residency::RowsOnly, Residency::Skeleton] {
        let mut fa = (*full.analysis).clone();
        fa.evict_to(level);
        let (bag_gone, refs_gone, syms_gone) =
            (fa.bag_is_evicted(), fa.refs_are_evicted(), fa.symbols_are_evicted());

        // THE invariant: no level keeps the bag while dropping the rows.
        assert!(
            !(refs_gone || syms_gone) || bag_gone,
            "{level:?} drops a row axis while keeping the bag — the combination \
             that makes `bag_present` hand out an evicted-symbols copy"
        );
        // The row axes move together: they persist as one generation.
        assert_eq!(refs_gone, syms_gone, "{level:?} split the row axes");

        // And each level strips exactly what it advertises.
        let expected = match level {
            Residency::Whole => (false, false),
            Residency::RowsOnly => (true, false),
            Residency::Skeleton => (true, true),
        };
        assert_eq!((bag_gone, refs_gone), expected, "{level:?} stripped the wrong axes");
        assert_eq!(fa.is_fully_resident(), level == Residency::Whole);
    }
}

/// `for_strip` is the one place the "rows only once the blob can rehydrate
/// them" rule lives — it used to be `let strip_rows = strip_bag && rows_ok`
/// written out at each tier. `rows_ok` false never yields a rows strip.
#[test]
fn for_strip_never_yields_rows_without_bag() {
    use crate::model::file_analysis::Residency;
    assert_eq!(Residency::for_strip(false), Residency::RowsOnly);
    assert_eq!(Residency::for_strip(true), Residency::Skeleton);
}

/// An enriched copy must carry the flags that describe the analysis it came
/// from. `degraded`, `bag_evicted` and the ref/symbol eviction flags are
/// `serde(skip)`, so the bincode round-trip this copy used to make reset them
/// to false and `after_deserialize` never put them back: the enriched view of
/// a DEGRADED analysis reported itself whole, and the consumers that gate on
/// degradation could not see it.
#[test]
fn an_enriched_copy_keeps_the_degraded_marker() {
    let idx = ModuleIndex::new_for_test();
    let lib = parse_source_to_cached(
        "package Lib;\nour @EXPORT_OK = ('make');\nsub make { my %h = (id => 1); return \\%h }\n1;\n",
        "Lib",
    );
    let consumer = parse_source_to_cached(
        "package App;\nuse Lib 'make';\nsub go { my $x = make(); return $x }\n1;\n",
        "App",
    );
    idx.register_workspace_module(lib.path.to_path_buf(), Arc::clone(&lib.analysis));

    // Mark the consumer degraded, as a parse/extract shortfall would.
    let mut fa = (*consumer.analysis).clone();
    fa.degraded = true;
    let degraded_consumer = Arc::new(CachedModule::new(
        crate::util::canonical_path::CanonicalPath::resolve(consumer.path.to_path_buf()),
        Arc::new(fa),
    ));
    idx.register_workspace_module(
        degraded_consumer.path.to_path_buf(),
        Arc::clone(&degraded_consumer.analysis),
    );

    let snap = idx
        .enriched_snapshot(&degraded_consumer)
        .expect("a degraded analysis still enriches");
    assert!(
        snap.degraded,
        "the enriched copy dropped the degraded marker, so it claims to be whole",
    );
}

/// A deleted file's loader-config shapes must go with it. `record_workspace_projections`
/// records them keyed by the contributor's path, and `record_loader_shapes`
/// retracts a contributor's entries only when that SAME file re-registers — so a
/// file that is deleted rather than edited never retracts, and its shapes type
/// `$conf` in a plugin's `register` for the rest of the session from a
/// contributor that no longer exists.
///
/// (`loaded_modules` deliberately has no inverse: several files may load one
/// module, so removing on one file's deletion would wrongly un-suppress the
/// entrypoint lint. Its reader is biased honest-quiet, so never-remove is the
/// safe direction there — unlike here, where the stale value is a TYPE.)
#[test]
fn unregistering_a_workspace_file_retracts_its_loader_shapes() {
    let dir = std::env::temp_dir().join(format!(
        "qx-unreg-shapes-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("App.pm");
    std::fs::write(
        &path,
        "package My::App;\nuse Mojolicious::Lite;\nplugin 'GenericCoApp', { minion => 1 };\n1;\n",
    )
    .unwrap();
    let canon = std::fs::canonicalize(&path).unwrap();

    let idx = ModuleIndex::new_for_test();
    let fa = build_fa(&std::fs::read_to_string(&path).unwrap());
    idx.record_workspace_projections(&canon, &fa);
    let _ = idx.register_workspace_resident(canon.clone(), Arc::new(fa));

    let shapes = |idx: &ModuleIndex| {
        let mut out: Vec<String> = Vec::new();
        idx.for_each_loader_shape(&mut |name, _, _| out.push(name.to_string()));
        out
    };
    assert!(
        shapes(&idx).iter().any(|n| n == "GenericCoApp"),
        "precondition: registration records the shape; got {:?}",
        shapes(&idx)
    );

    idx.unregister_workspace_path(&canon);
    assert!(
        !shapes(&idx).iter().any(|n| n == "GenericCoApp"),
        "a departed contributor's loader shape survived unregistration: {:?}",
        shapes(&idx)
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The file a declaration was found in.
fn home(at: &Option<crate::model::file_analysis::Declared>) -> &str {
    at.as_ref().and_then(|at| at.module.path.to_str()).unwrap_or_default()
}

/// A cross-package typeglob install (`*{'DateTime::_ymd2rd'} = sub {…}`
/// inside `package DateTime::PP`) attributes the synthesized sub to the
/// TARGET package at build time. Nothing in the file DECLARES `DateTime`,
/// so the class-keyed method lookup can only find the installing module
/// through the provider index — and that index is what this pins, together
/// with the resolution it serves.
///
/// The narrowing is the point: the name-keyed reverse index is keyed by
/// `new`/`_ymd2rd`, not by `DateTime`, so answering "who declares this
/// method for this class" from it means fetching every module declaring a
/// sub of that name. Here the noise modules all declare `_ymd2rd` in their
/// own packages and must NOT enter the candidate set.
#[test]
fn typeglob_install_is_found_through_the_class_keyed_provider_index() {
    use crate::model::file_analysis::MethodResolution;
    let idx = ModuleIndex::new_for_test();

    let reg = |name: &str, src: &str| {
        let path = PathBuf::from(format!("/fake/glob/{}.pm", name.replace("::", "_")));
        let _ = idx.register_workspace_resident(path, Arc::new(build_fa(src)));
    };
    reg("DateTime", "package DateTime;\nsub new { bless {}, shift }\n1;\n");
    reg(
        "DateTime::PP",
        "package DateTime::PP;\n*{ 'DateTime::_ymd2rd' } = sub { 42 };\n1;\n",
    );
    // Same METHOD NAME, unrelated packages — the name bucket's noise.
    for i in 0..8 {
        reg(
            &format!("Noise::N{i}"),
            &format!("package Noise::N{i};\nsub _ymd2rd {{ {i} }}\n1;\n"),
        );
    }

    assert!(
        idx.modules_with_symbol("_ymd2rd").len() >= 9,
        "fixture must make the name bucket wide"
    );

    // End-to-end: a caller's `DateTime->_ymd2rd` resolves to the installer.
    let caller = build_fa("package Caller;\nsub go { return DateTime->_ymd2rd(1); }\n1;\n");
    match caller.resolve_method_in_ancestors("DateTime", "_ymd2rd", Some(&idx)) {
        Some(MethodResolution::CrossFile { class, at, .. }) => {
            assert_eq!(class, "DateTime");
            assert_eq!(home(&at), "/fake/glob/DateTime_PP.pm");
        }
        other => panic!("expected the installing module as the def home, got {other:?}"),
    }
    assert_eq!(
        home(&crate::model::file_analysis::declared_in_package(&idx, "DateTime", "_ymd2rd")),
        "/fake/glob/DateTime_PP.pm",
        "the installing module is the home of DateTime::_ymd2rd"
    );
    // The candidate set stays CLASS-keyed: the eight same-named noise
    // modules are in the name bucket and must not be in this one.
    assert_eq!(
        idx.modules_providing_package("DateTime"),
        vec!["DateTime".to_string(), "DateTime::PP".to_string()],
        "only the declaring module and the typeglob installer provide DateTime"
    );
}

/// The ancestor walk and the typeglob fallback ask DIFFERENT questions
/// over overlapping candidate sets, and this is the difference. The walk
/// sees through a re-export and admits class-content variables; the
/// fallback does neither. So a file the walk REJECTED can still be the
/// fallback's answer.
///
/// Pinned because the two enumerations overlap almost entirely (98.6% of
/// the fallback's fetches on the substrate, 100% in a duplicated-package
/// corpus, are files the walk just decoded), which makes "have the walk
/// answer for both" a standing temptation. It is only sound while the two
/// verdicts stay separate. The rejected file is the ONLY match here, so a
/// version that reused the walk's own verdict answers `None` rather than
/// passing by luck on an earlier provider.
///
/// `docs/adr/sibling-forks.md` has the measurement that says collapsing
/// the overlap buys nothing.
#[test]
fn typeglob_fallback_still_answers_from_a_candidate_the_ancestor_walk_rejected() {
    use crate::model::file_analysis::{CrossFileLookup, MethodResolution, SymKind};
    let idx = ModuleIndex::new_for_test();

    let reg = |name: &str, fa: crate::model::file_analysis::FileAnalysis| {
        let path = PathBuf::from(format!("/fake/overlap/{}.pm", name.replace("::", "_")));
        let _ = idx.register_workspace_resident(path, Arc::new(fa));
    };

    // `Widget` declares `paint` itself, but only as a RE-EXPORT — the
    // ancestor walk sees through it (`is_reexport`) and finds no member.
    let mut widget = build_fa("package Widget;\nsub paint { 1 }\n1;\n");
    widget.edit_symbols(|sym| {
        if sym.name == "paint" && matches!(sym.kind, SymKind::Sub | SymKind::Method) {
            sym.flags.insert(crate::model::file_analysis::SymbolFlags::REEXPORT);
        }
    });
    reg("Widget", widget);
    // A second provider of `Widget`, sorting FIRST, that installs a
    // different method — so the fallback's scan must run past it and reach
    // the file the walk already decoded.
    reg(
        "Aaa::Painter",
        build_fa("package Aaa::Painter;\n*{ 'Widget::draw' } = sub { 2 };\n1;\n"),
    );

    assert_eq!(
        idx.modules_providing_package("Widget"),
        vec!["Aaa::Painter".to_string(), "Widget".to_string()],
        "fixture must give the class two providers, the non-answer sorting first"
    );
    assert_eq!(
        idx.visible_def_candidates("Widget", Acquire::Land).len(),
        1,
        "fixture must put `Widget`'s own file in the walk's path — the overlap"
    );

    assert_eq!(
        home(&crate::model::file_analysis::declared_in_package(&idx, "Widget", "paint")),
        "/fake/overlap/Widget.pm",
        "the fallback does not see through the re-export the walk sees through"
    );
    let caller = build_fa("package Caller;\nsub go { return Widget->paint(); }\n1;\n");
    match caller.resolve_method_in_ancestors("Widget", "paint", Some(&idx)) {
        Some(MethodResolution::CrossFile { class, at, .. }) => {
            assert_eq!(class, "Widget");
            assert_eq!(home(&at), "/fake/overlap/Widget.pm");
        }
        other => panic!("the walk-rejected candidate must still answer, got {other:?}"),
    }
}

/// The companion to the verdict rule: WHICH module wins when several
/// provide the class. The fallback scans providers in SORTED order, so an
/// installer sorting before `cls` answers even though the walk decoded
/// `cls`'s own file first. Anything that answered straight out of the walk
/// loop would return `cls` here instead.
#[test]
fn typeglob_fallback_keeps_its_provider_ordering_across_the_overlap() {
    use crate::model::file_analysis::{MethodResolution, SymKind};
    let idx = ModuleIndex::new_for_test();

    let reg = |name: &str, fa: crate::model::file_analysis::FileAnalysis| {
        let path = PathBuf::from(format!("/fake/order/{}.pm", name.replace("::", "_")));
        let _ = idx.register_workspace_resident(path, Arc::new(fa));
    };

    let mut widget = build_fa("package Widget;\nsub paint { 1 }\n1;\n");
    widget.edit_symbols(|sym| {
        if sym.name == "paint" && matches!(sym.kind, SymKind::Sub | SymKind::Method) {
            sym.flags.insert(crate::model::file_analysis::SymbolFlags::REEXPORT);
        }
    });
    reg("Widget", widget);
    // Sorts first AND matches — so both providers are answers and only the
    // order decides.
    reg(
        "Aaa::Painter",
        build_fa("package Aaa::Painter;\n*{ 'Widget::paint' } = sub { 2 };\n1;\n"),
    );

    let caller = build_fa("package Caller;\nsub go { return Widget->paint(); }\n1;\n");
    match caller.resolve_method_in_ancestors("Widget", "paint", Some(&idx)) {
        Some(MethodResolution::CrossFile { at, .. }) => {
            assert_eq!(
                home(&at),
                "/fake/order/Aaa_Painter.pm",
                "the sorted provider scan decides, not the walk's fetch order"
            );
        }
        other => panic!("expected the fallback's provider-ordered home, got {other:?}"),
    }
}

/// The provider edge is symbol-derived, so a symbol-EVICTED resident copy
/// must replay it from the per-path record like the name edges do. Without
/// the replay the installer silently stops providing its target package
/// the first time a same-named sibling re-registers — a wrong-empty answer,
/// not a crash.
#[test]
fn provider_edges_replay_for_a_symbol_evicted_copy() {
    let idx = ModuleIndex::new_for_test();
    let pp = PathBuf::from("/fake/globstrip/PP.pm");
    register_stripped(&idx, pp, build_fa("package DateTime::PP;\n*{ 'DateTime::_ymd2rd' } = sub { 42 };\n1;\n"));
    assert_eq!(
        idx.modules_providing_package("DateTime"),
        vec!["DateTime::PP".to_string()],
        "the stripped copy's provider edge must come from the pre-strip record"
    );
}

/// The witness seams' retry gate: a one-shot process's `enriched_present` is
/// `bag_present` — never a distinct view — so `serves_enriched` must say no,
/// or every R4 escalation pays a fetch to learn nothing (measured: 706k
/// no-op fetches, 5.3% of a cold `--check` wall on a script-heavy corpus).
/// Marking long-lived (the server) turns the retries back on.
#[test]
fn serves_enriched_follows_the_long_lived_mark() {
    use crate::model::file_analysis::CrossFileLookup;
    let idx = ModuleIndex::new_for_cli();
    assert!(
        !idx.serves_enriched(),
        "one-shot: the overlay is off, so a retry can never see a distinct view"
    );
    idx.mark_long_lived();
    assert!(
        idx.serves_enriched(),
        "long-lived: the overlay is live and the seams' retries are worth paying"
    );
}

/// Rung 8 of `docs/prompt-relational-iteration.md` (overlay key honesty):
/// the BRIDGE relation rides the enrichment key. The stamp freezes a
/// bridging module's identity into the overlay's `MethodTarget`s, and a
/// bridging module is not a candidate of any of the consumer's dep names —
/// only the relation hash sees it. Without it, registering (or editing) a
/// plugin that bridges into the consumer's own class leaves the consumer's
/// overlay validating stale.
#[test]
fn a_new_bridge_to_the_consumers_class_moves_the_enrichment_key() {
    let idx = ModuleIndex::new_for_test();
    let consumer = parse_source_to_cached(
        "package App::Ctl;\nsub go { my $self = shift; return $self->helper_x() }\n1;\n",
        "App::Ctl",
    );
    idx.register_workspace_module(consumer.path.to_path_buf(), Arc::clone(&consumer.analysis));
    let snap1 = idx.enriched_snapshot(&consumer).expect("snapshot v1");
    let snap1b = idx.enriched_snapshot(&consumer).expect("snapshot v1 cached");
    assert!(Arc::ptr_eq(&snap1, &snap1b), "key stable before the bridge lands");

    // A plugin file bridges an entity into the consumer's OWN class — a
    // read enrichment makes through the bridged arm, invisible to the
    // dep-name closure.
    cache_bridged(
        &idx,
        "My::Plugin",
        "package My::Plugin;\nsub helper_x { return bless {}, 'W' }\n1;\n",
        "helper_x",
        "App::Ctl",
    );

    let snap2 = idx.enriched_snapshot(&consumer).expect("snapshot v2");
    assert!(
        !Arc::ptr_eq(&snap1, &snap2),
        "a new bridge into the consumer's class must move its enrichment key — \
         the overlay froze bridged resolution state the dep-name walk cannot see"
    );
}

/// A Background write LANDS on an open path the open-doc lane has not
/// recorded yet — and the consumer edge it declares exists immediately.
///
/// The suppression rule protects an open-doc BASELINE, so it only means
/// something once one exists. Keyed on mere openness it yielded to a writer
/// that did not exist: between `didOpen` and the first debounced refresh the
/// file had no record at all, declared no dependencies, and a watcher-driven
/// wave over one of its providers found no consumer and marked nobody. The
/// verdict lied too — `Unchanged` about a path the index had never seen.
///
/// Two-sided on purpose. The `FirstSeen` assertion cannot be satisfied by the
/// fail-open default, and the suppression assertion below it pins that the
/// fix did not simply delete the rule.
#[test]
fn a_background_write_lands_until_the_open_doc_lane_has_recorded() {
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::{Surface, SurfaceVerdict};

    let idx = ModuleIndex::new_for_cli();
    let consumer = std::path::PathBuf::from("/fake/Con.pm");
    let provider = std::path::PathBuf::from("/fake/Prov.pm");
    let con = parse_source_to_cached("package Con;\nuse Prov;\nsub r { 1 }\n1;\n", "Con");
    let prov = parse_source_to_cached("package Prov;\nsub m { 1 }\n1;\n", "Prov");
    idx.record_surface(&provider, &prov.analysis);

    idx.mark_doc_open(&consumer);
    let v = idx.record_surface(&consumer, &con.analysis);
    assert_eq!(
        v,
        SurfaceVerdict::FirstSeen,
        "a Background write on an open path with NO open-doc record was \
         suppressed, and told its caller `Unchanged` about a file the index \
         has never seen"
    );
    assert!(
        idx.stale_after(&provider).dependents.contains(&crate::util::canonical_path::CanonicalPath::resolve(&consumer)),
        "the consumer edge must exist as soon as the record does — without \
         it a wave over Prov marks nobody, which is 6a's whole inert lane"
    );

    // The rule still applies once there IS a baseline to protect: an
    // open-doc write claims the path, and Background leaves the record be.
    idx.record_and_dirty_value(
        &consumer,
        Surface::project(&con.analysis),
        || None,
        SurfaceWrite::OpenDoc,
    );
    let moved = parse_source_to_cached(
        "package Con;\nuse Prov;\nsub r { 1 }\nsub s { 2 }\n1;\n",
        "Con",
    );
    assert_eq!(
        idx.record_surface(&consumer, &moved.analysis),
        SurfaceVerdict::Changed,
        "the registered copy moved, and other files read their types off it"
    );
    assert_eq!(
        idx.record_and_dirty_value(&consumer, Surface::project(&con.analysis), || None, SurfaceWrite::OpenDoc).verdict,
        SurfaceVerdict::Unchanged,
        "a Background write must leave the open-doc lane's record alone: the \
         buffer said this before and says it still"
    );
}

/// The sweep probe store answers a repeated probe without re-running it,
/// re-runs after a shape bump, and never keeps "file never shredded".
#[test]
fn sweep_probe_memo_is_stamp_keyed_and_keeps_only_proven_verdicts() {
    use super::registration::RowProbe;
    let idx = ModuleIndex::new_for_test();
    let path = std::path::Path::new("/sweep-probe-memo/A.pm");
    let member = || RowProbe::Member { name: "m".into(), class: "A".into() };
    let runs = std::cell::Cell::new(0);
    let probe = |idx: &ModuleIndex, p: RowProbe, v: Option<Option<bool>>| {
        idx.memo_row_probe(path, p, || {
            runs.set(runs.get() + 1);
            v
        })
    };

    // Closed: every probe runs.
    probe(&idx, member(), Some(Some(false)));
    probe(&idx, member(), Some(Some(false)));
    assert_eq!(runs.get(), 2);

    let _g = SweepProbeGuard::open();
    runs.set(0);
    assert_eq!(probe(&idx, member(), Some(Some(false))), Some(Some(false)));
    assert_eq!(probe(&idx, member(), Some(Some(true))), Some(Some(false)), "served from the memo");
    assert_eq!(runs.get(), 1);

    // A different probe kind on the same file is its own entry.
    probe(&idx, RowProbe::Name("m".into()), Some(Some(true)));
    assert_eq!(runs.get(), 2);

    // A shape bump voids the remembered verdict.
    idx.core.note_shape_change();
    assert_eq!(probe(&idx, member(), Some(Some(true))), Some(Some(true)));
    assert_eq!(runs.get(), 3);

    // Unknowns fail open every time — never remembered.
    let sym = || RowProbe::SymName("never".into());
    assert_eq!(probe(&idx, sym(), Some(None)), Some(None));
    assert_eq!(probe(&idx, sym(), None), None);
    assert_eq!(runs.get(), 5);
}

/// A stripped copy replays its recorded feed, handler-owner bridges
/// included: owning a handler bridges it, and the owner is read from the
/// symbols the strip drops.
#[test]
fn a_stripped_copy_keeps_its_handler_owner_bridges() {
    use crate::index::module_index::ModuleEdgeIndexes;
    let mut fa = build_fa(
        "package My::Emitter;\nuse parent 'Mojo::EventEmitter';\n\
         sub register { my $self = shift; $self->on('ready', sub { 1 }); }\n",
    );
    // Only ownership may carry the bridge here.
    fa.plugin.namespaces.clear();
    assert!(
        fa.symbols().iter().any(|s| s.kind == crate::model::file_analysis::SymKind::Handler),
        "the fixture must emit a handler"
    );
    let bridges = |edges: &ModuleEdgeIndexes| -> Vec<String> {
        edges
            .snapshot()
            .into_iter()
            .filter(|(map, _, _)| *map == "bridges")
            .map(|(_, key, _)| key)
            .collect()
    };
    let path = PathBuf::from("/fake/emitter.pm");
    let edges = ModuleEdgeIndexes::new();
    edges.feed("My::Emitter", &path, &fa, FiledUnder::EachPackage);
    let whole = bridges(&edges);
    assert!(!whole.is_empty(), "the owned handler bridges its owner");

    fa.evict_to(crate::model::file_analysis::Residency::Skeleton);
    edges.retract("My::Emitter", &path);
    edges.feed("My::Emitter", &path, &fa, FiledUnder::EachPackage);
    assert_eq!(bridges(&edges), whole, "the stripped replay lost a bridge");
}

/// The server's shape of a gated file: a STRIPPED registered copy that
/// rehydrates on demand. Its views still hand out the applied copy, and a
/// consumer resolves the gated accessor through it.
#[test]
fn a_stripped_gated_copy_rehydrates_into_its_applied_view() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::model::file_analysis::{CrossFileLookup, MethodResolution, SymKind};
    let mid = parse_source_to_cached("package Mid;\nuse parent 'DBIx::Class::Core';\n1;\n", "Mid");
    let leaf = parse_source_to_cached(
        "package Leaf;\nuse base 'Mid';\n__PACKAGE__->add_columns(qw/id name/);\n1;\n",
        "Leaf",
    );
    assert!(!leaf.analysis.plugin.gated_emissions.is_empty(), "fixture: gate is cross-file");
    let whole = leaf.analysis.clone();
    let cache = Arc::new(PackBagCache::new(8 * 1024 * 1024, move |_p: &std::path::Path, _want_bag: bool| {
        Ok((*whole).clone())
    }));
    let idx = ModuleIndex::new_for_cli().with_bag_cache(cache);
    idx.insert_cache("Mid", Some(mid));
    let mut stripped = (*leaf.analysis).clone();
    stripped.evict_to(crate::model::file_analysis::Residency::Skeleton);
    assert!(stripped.symbols_are_evicted(), "fixture must model the workspace strip");
    let stripped = Arc::new(CachedModule::new(leaf.path.clone(), Arc::new(stripped)));
    idx.insert_cache("Leaf", Some(stripped.clone()));

    let view = idx.symbols_present(&stripped);
    assert!(
        view.symbols().iter().any(|s| s.name == "name" && s.kind == SymKind::Method),
        "the rehydrated view carries the gated accessor"
    );
    let consumer = parse_source_to_cached("package Use;\nsub f { 1 }\n1;\n", "Use");
    assert!(matches!(
        consumer.analysis.resolve_method_in_ancestors("Leaf", "name", Some(&idx)),
        Some(MethodResolution::CrossFile { .. })
    ));
}

#[test]
fn a_module_name_s_ends_row_speaks_for_every_file_under_it() {
    // Two files under one package name, one whose `bail` never comes back
    // and one whose `bail` does: a call may reach either, so the name ends
    // both ways, whichever file feeds first.
    use crate::index::module_index::ModuleEdgeIndexes;
    use crate::model::witnesses::Ends;
    let dies = build_fa("package Pkg;\nsub bail { die 'x' }\n1;\n");
    let returns = build_fa("package Pkg;\nsub bail { return 1 }\n1;\n");
    for (first, second) in [(&dies, &returns), (&returns, &dies)] {
        let edges = ModuleEdgeIndexes::new();
        edges.feed("Pkg", &PathBuf::from("/fake/a.pm"), first, FiledUnder::EachPackage);
        edges.feed("Pkg", &PathBuf::from("/fake/b.pm"), second, FiledUnder::EachPackage);
        let ends = edges.callable_ends("bail").expect("a never-returning declarer is recorded");
        assert!(ends.contains(Ends::COMPLETES), "the returning declaration was dropped: {ends:?}");
    }
}

#[test]
fn a_callable_that_writes_its_arguments_is_not_one_that_never_comes_back() {
    // A sub writing `$_[0]` has a row as a never-returning one does, so a
    // row's presence does not say a call may not come back: asked of the
    // writer alone it is no, and one never-returning declarer among
    // returning ones is still yes.
    use crate::index::module_index::ModuleEdgeIndexes;
    let bump = build_fa("package Pkg;\nsub bump { $_[0] = 5 }\n1;\n");
    let dies = build_fa("package Die;\nsub bump { die 'x' }\n1;\n");
    let edges = ModuleEdgeIndexes::new();
    edges.feed("Pkg", &PathBuf::from("/fake/pkg.pm"), &bump, FiledUnder::EachPackage);
    assert!(edges.callable_ends("bump").is_some(), "the writer has a row");
    assert!(!edges.callable_never_completes("bump"));
    edges.feed("Die", &PathBuf::from("/fake/die.pm"), &dies, FiledUnder::EachPackage);
    assert!(edges.callable_never_completes("bump"));
}

#[test]
fn a_module_s_row_says_which_of_its_subs_write_their_arguments() {
    // Whether a sub writes the scalars it is handed is its own body's
    // syntax: the row holds it for a whole copy and its stripped replay
    // alike, and a declarer with no row writes none.
    use crate::index::module_index::ModuleEdgeIndexes;
    use crate::model::file_analysis::MemberEnds;
    use crate::model::witnesses::Ends;
    let mut fa = build_fa("package Pkg;\nsub bump { $_[0] = 5 }\nsub pure { my ($v) = @_; 1 }\n1;\n");
    let path = PathBuf::from("/fake/pkg.pm");
    let edges = ModuleEdgeIndexes::new();
    edges.feed("Pkg", &path, &fa, FiledUnder::EachPackage);
    let writes = |edges: &ModuleEdgeIndexes, name: &str| match edges.member_ends("Pkg", name) {
        MemberEnds::Declared(e) => e.contains(Ends::WRITES_ARGS),
        other => panic!("{name} is declared: {other:?}"),
    };
    assert!(writes(&edges, "bump"));
    assert!(!writes(&edges, "pure"));
    fa.evict_to(crate::model::file_analysis::Residency::Skeleton);
    edges.retract("Pkg", &path);
    edges.feed("Pkg", &path, &fa, FiledUnder::EachPackage);
    assert!(writes(&edges, "bump"), "the stripped replay lost the write");
    assert!(!writes(&edges, "pure"));
    // A copy whose bag is gone (a warm start's) spells it from its surface.
    let mut fa = build_fa("package Pkg;\nsub bump { $_[0] = 5 }\nsub pure { my ($v) = @_; 1 }\n1;\n");
    let surface = crate::model::surface::Surface::project(&fa);
    fa.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    let edges = ModuleEdgeIndexes::new();
    edges.record_names(&path, &fa, &surface);
    fa.evict_to(crate::model::file_analysis::Residency::Skeleton);
    edges.feed("Pkg", &path, &fa, FiledUnder::EachPackage);
    assert!(writes(&edges, "bump"), "a bag-less copy lost the write");
    assert!(!writes(&edges, "pure"));
}

/// Candidate order is path order whatever order the files registered in,
/// and a re-registered path replaces its own entry.
#[test]
fn def_candidates_hold_path_order_under_any_insert_order() {
    let b = parse_source_to_cached("package B; 1;", "B");
    let a = parse_source_to_cached("package A; 1;", "A");
    let c = parse_source_to_cached("package C; 1;", "C");
    let mut bucket = DefCandidates::default();
    for m in [&b, &c, &a] {
        bucket.upsert("main", m.clone());
    }
    let paths = |d: &DefCandidates| d.iter().map(|m| m.path.clone()).collect::<Vec<_>>();
    assert_eq!(paths(&bucket), vec![a.path.clone(), b.path.clone(), c.path.clone()]);

    let b2 = parse_source_to_cached("package B; sub f {} 1;", "B");
    bucket.upsert("main", b2.clone());
    assert_eq!(bucket.len(), 3);
    assert!(Arc::ptr_eq(&bucket[1], &b2));

    bucket.remove_path("main", &a.path);
    assert_eq!(paths(&bucket), vec![b.path.clone(), c.path.clone()]);
}

/// A held file's role is on its record: a landing from the `@INC` tier is a
/// dependency, a front-door registration of the same path makes it the
/// project's and keeps it so against a later landing, and unregistering the
/// project's file takes its workspace role away — while the workspace sweep
/// sees exactly the workspace-role files.
#[test]
fn a_held_file_reads_its_role_from_its_record() {
    use crate::model::file_analysis::FileRole;
    let idx = ModuleIndex::new_for_test();
    let dep = parse_source_to_cached("package Ext::Lib;\nsub f { 1 }\n1;", "Ext::Lib");
    let mine = parse_source_to_cached("package My::App;\nsub g { 1 }\n1;", "My::App");
    let swept = |idx: &ModuleIndex| {
        let mut v = Vec::new();
        idx.for_each_registered_file(&mut |cm| v.push(cm.path.clone()));
        v
    };

    idx.insert_cache("Ext::Lib", Some(Arc::clone(&dep)));
    assert_eq!(idx.file_role(&dep.path), Some(FileRole::Dependency));
    assert_eq!(idx.file_role(&mine.path), None, "nothing held there yet");

    idx.register_workspace_module(mine.path.to_path_buf(), Arc::clone(&mine.analysis));
    assert_eq!(idx.file_role(&mine.path), Some(FileRole::Workspace));
    assert_eq!(swept(&idx), vec![mine.path.clone()], "the sweep sees the project's file only");

    // The tier finding the project's own file does not demote it.
    idx.insert_cache("My::App", Some(Arc::clone(&mine)));
    assert_eq!(idx.file_role(&mine.path), Some(FileRole::Workspace));

    idx.unregister_workspace_path(&mine.path);
    assert_ne!(idx.file_role(&mine.path), Some(FileRole::Workspace));
    assert!(swept(&idx).is_empty());
    assert_eq!(idx.file_role(&dep.path), Some(FileRole::Dependency), "the tier's record stays");
}

/// A landed dependency is held by path like every other file: its record,
/// its path home (`cached_by_path` is one lookup) and the all-roles sweep —
/// never the project's sweep.
#[test]
fn a_landed_dependency_has_a_path_home() {
    use crate::model::file_analysis::{CrossFileLookup, FileRole};
    let idx = ModuleIndex::new_for_test();
    let dep = parse_source_to_cached("package Ext::Home;\nsub f { 1 }\n1;", "Ext::Home");
    idx.insert_cache("Ext::Home", Some(Arc::clone(&dep)));

    assert_eq!(idx.file_role(&dep.path), Some(FileRole::Dependency));
    let held = idx.cached_by_path(&dep.path).expect("the path home holds the landing");
    assert!(Arc::ptr_eq(&held, &idx.get_cached("Ext::Home", Acquire::Land).unwrap()), "one copy serves the slot and the path");
    let mut all = Vec::new();
    idx.for_each_cached_file(&mut |cm| all.push(cm.path.clone()));
    assert_eq!(all, vec![dep.path.clone()]);
    let mut mine = Vec::new();
    idx.for_each_registered_file(&mut |cm| mine.push(cm.path.clone()));
    assert!(mine.is_empty(), "a dependency is not the project's");
}

/// The map's order picks the slot — what `require` would load — not the
/// path order the candidate table keeps, and a re-derivation (the winner
/// leaving) falls back to the map's next file.
#[test]
fn a_dependency_slot_follows_the_map_order() {
    use crate::model::file_analysis::CrossFileLookup;
    let idx = ModuleIndex::new_for_test();
    let src = "package Twin::Order;\nsub f { 1 }\n1;";
    let mk = |dir: &str| {
        let a = parse_source_to_cached(src, "Twin::Order");
        Arc::new(CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from(format!("/{dir}/Twin/Order.pm"))),
            Arc::clone(&a.analysis),
        ))
    };
    let (first, second) = (mk("zz"), mk("aa"));
    idx.insert_cache_providers("Twin::Order", Some(vec![Arc::clone(&first), Arc::clone(&second)]));
    assert_eq!(idx.get_cached("Twin::Order", Acquire::Land).unwrap().path, first.path, "the map's first file wins");
    assert_eq!(idx.def_candidates("Twin::Order", Acquire::Land).len(), 2);

    // The winner's path turns out to be the project's: it leaves the tier,
    // and the slot re-derives to the map's next file.
    let mine = Arc::clone(&first.analysis);
    idx.register_workspace_module(first.path.to_path_buf(), mine);
    idx.unregister_workspace_path(&first.path);
    assert_eq!(idx.get_cached("Twin::Order", Acquire::Land).unwrap().path, second.path);
}

/// A dependency record lives exactly as long as its candidacy: the inverse
/// that removes it from the name's candidates and slot takes its record and
/// path home with it.
#[test]
fn a_dependency_record_does_not_outlive_its_slot() {
    use crate::model::file_analysis::CrossFileLookup;
    let idx = ModuleIndex::new_for_test();
    let dep = parse_source_to_cached("package Ext::Gone;\nsub f { 1 }\n1;", "Ext::Gone");
    idx.insert_cache("Ext::Gone", Some(Arc::clone(&dep)));
    assert_eq!(idx.modules_with_symbol("f"), vec!["Ext::Gone"]);

    idx.unregister_workspace_path(&dep.path);
    assert_eq!(idx.file_role(&dep.path), None, "the record went with the landing");
    assert!(idx.cached_by_path(&dep.path).is_none(), "and the path home");
    assert!(idx.get_cached("Ext::Gone", Acquire::Land).is_none(), "and the slot");
    assert!(idx.def_candidates("Ext::Gone", Acquire::Land).is_empty(), "and the candidacy");
    assert!(idx.modules_with_symbol("f").is_empty(), "and the edge feed");
}

/// A map move mid-session is a generation bump, not a retire: every ask is
/// asked again against the new map, which carries over a file it still
/// places, held and unchanged, without parsing it again; lands what it newly
/// places (a miss under the old map, a root that now shadows another); and
/// once the re-asks drain, the idle sweep takes back what it no longer
/// places, from the slot, the candidates and the records alike.
#[test]
fn a_map_move_restamps_what_it_still_places_and_sweeps_the_rest() {
    use crate::build::dependency_map::Ask;
    use crate::model::file_analysis::CrossFileLookup;
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "d5-map-move-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["r1", "r2", "r3", "proj"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    let (r1, r2, r3) = (base.join("r1"), base.join("r2"), base.join("r3"));
    std::fs::write(r1.join("Kept.pm"), "package Kept;\nsub k { 1 }\n1;\n").unwrap();
    std::fs::write(r1.join("Shadowed.pm"), "package Shadowed;\nsub old { 1 }\n1;\n").unwrap();
    std::fs::write(r2.join("Gone.pm"), "package Gone;\nsub g { 1 }\n1;\n").unwrap();
    std::fs::write(r3.join("Shadowed.pm"), "package Shadowed;\nsub fresh { 1 }\n1;\n").unwrap();
    std::fs::write(r3.join("Late.pm"), "package Late;\nsub l { 1 }\n1;\n").unwrap();
    let at = |p: std::path::PathBuf| CanonicalPath::resolve(p);

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[r1.clone(), r2.clone()]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    for n in ["Kept", "Shadowed", "Gone", "Late"] {
        idx.request(Ask::Name(n.to_string()));
    }
    idx.wait_idle();
    let gen1 = idx.core.map_generation();
    let kept = idx.get_cached("Kept", Acquire::Land).expect("Kept lands from r1");
    assert_eq!(idx.get_cached("Shadowed", Acquire::Land).unwrap().path, at(r1.join("Shadowed.pm")));
    assert!(idx.get_cached("Gone", Acquire::Land).is_some(), "Gone lands from r2");
    assert!(idx.get_cached("Late", Acquire::Land).is_none(), "nothing under the first map places Late");
    assert_eq!(idx.core.asked.get(&Ask::Name("Late".into())).map(|e| *e), Some((gen1, Outcome::Miss)));

    // The map moves: r2 leaves, r3 comes in ahead of r1.
    idx.set_search_roots_for_test(&[r3.clone(), r1.clone()]);
    idx.wait_idle();
    let gen2 = idx.core.map_generation();
    assert_eq!(gen2, gen1 + 1, "a move is one generation");

    let kept_after = idx.get_cached("Kept", Acquire::Land).expect("the new map still places Kept");
    assert!(Arc::ptr_eq(&kept, &kept_after), "a held, unchanged file is restamped, never parsed again");

    let shadowed = idx.def_candidates("Shadowed", Acquire::Land);
    assert_eq!(idx.get_cached("Shadowed", Acquire::Land).unwrap().path, at(r3.join("Shadowed.pm")), "the new first root wins");
    assert_eq!(shadowed.len(), 2, "the shadowed copy stays a candidate");

    assert!(idx.get_cached("Late", Acquire::Land).is_some(), "a miss is asked again, and lands under the new map");

    let gone = at(r2.join("Gone.pm"));
    assert!(idx.get_cached("Gone", Acquire::Land).is_none(), "the sweep clears the slot");
    assert!(idx.def_candidates("Gone", Acquire::Land).is_empty(), "the sweep drops the candidate");
    assert_eq!(idx.file_role(&gone), None, "the sweep retires the record");
    assert_eq!(idx.core.asked.get(&Ask::Name("Gone".into())).map(|e| *e), Some((gen2, Outcome::Miss)));
    assert!(
        idx.core.asked.iter().all(|e| e.value().0 == gen2),
        "the sweep forgets the older generation's asks"
    );
    assert!(!idx.core.map_moving.load(std::sync::atomic::Ordering::Acquire));
    let _ = std::fs::remove_dir_all(&base);
}

/// A moved map wipes no row and still answers from the new map: a
/// dependency row holds its file as written, and what an inherited `import`
/// lends is read at query time through whatever the map now places. `Child`
/// exports nothing and inherits `Parent`'s own `import`; the map first
/// places a `Parent` exporting `one`, then one exporting `two`.
#[test]
fn a_map_move_keeps_the_rows_and_answers_from_the_new_map() {
    use crate::index::module_cache;
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "d6-map-move-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["ra", "r1", "r2", "proj"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    let (ra, r1, r2) = (base.join("ra"), base.join("r1"), base.join("r2"));
    std::fs::write(ra.join("Child.pm"), "package Child;\nour @ISA = ('Parent');\n1;\n").unwrap();
    std::fs::write(r1.join("Parent.pm"), "package Parent;\nsub import { }\nour @EXPORT = qw(one);\nsub one { 1 }\n1;\n")
        .unwrap();
    std::fs::write(r2.join("Parent.pm"), "package Parent;\nsub import { }\nour @EXPORT = qw(two);\nsub two { 2 }\n1;\n")
        .unwrap();
    let child = CanonicalPath::resolve(ra.join("Child.pm"));
    let old_parent = CanonicalPath::resolve(r1.join("Parent.pm"));
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    module_cache::init_schema(&conn).unwrap();
    let rows = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row("SELECT COUNT(*) FROM modules", [], |r| r.get(0)).unwrap()
    };
    let lent = |idx: &ModuleIndex| -> Vec<String> {
        let c = idx.get_cached("Child", Acquire::Land).expect("Child is held");
        c.analysis.export_surface_with_index("Child", idx).default_set().to_vec()
    };
    let land = |idx: &ModuleIndex, roots: &[std::path::PathBuf]| {
        idx.set_search_roots_for_test(roots);
        idx.wait_idle();
        let map = idx.dependency_map().expect("a published map");
        let mut parser = crate::index::module_resolver::create_parser();
        for n in ["Child", "Parent"] {
            assert!(idx.land_module(Some(&conn), &map, n, &mut parser).1.is_some(), "{n} lands");
        }
    };

    // Each map is published before the workspace root wakes the resolver
    // thread, which would otherwise read the real `@INC` over it.
    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[ra.clone(), r1.clone()]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    land(&idx, &[ra.clone(), r1.clone()]);
    assert_eq!(lent(&idx), ["one"]);
    let stored = module_cache::load_dependency_row(&conn, &child).expect("Child's row");
    assert!(stored.export.is_empty(), "the row holds Child as written, nothing borrowed");
    assert_eq!(rows(&conn), 2);

    // The map moves: r1's Parent leaves, r2's comes in.
    land(&idx, &[ra.clone(), r2.clone()]);
    assert_eq!(lent(&idx), ["two"], "the inherited import answers through the new map");
    assert!(module_cache::load_dependency_row(&conn, &old_parent).is_some(), "the move wipes no row");
    assert_eq!(rows(&conn), 3);

    // The next session opens the same store under the new map: Child comes
    // back from its row, and still lends what the new map places.
    let next = ModuleIndex::new_for_test();
    next.set_search_roots_for_test(&[ra.clone(), r2.clone()]);
    next.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    land(&next, &[ra.clone(), r2.clone()]);
    assert_eq!(lent(&next), ["two"]);
    assert_eq!(rows(&conn), 3, "one row per file, whichever map wrote it");
    let _ = std::fs::remove_dir_all(&base);
}

/// A landed dependency is recorded like every other tier's file, with the
/// surface its row was persisted with: cold, from the row in the next
/// session, and with no store at all.
/// Opening and closing it hands the record back to the disk state, and a
/// retired landing takes its record with it.
#[test]
fn a_landed_dependency_records_the_surface_its_row_describes() {
    use crate::index::module_cache;
    use crate::index::module_index::SurfaceWrite;
    use crate::model::surface::{surface_fingerprint, Surface};
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "d10b-dep-surface-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["inc", "proj"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    let inc = base.join("inc");
    std::fs::write(inc.join("Dep.pm"), "package Dep;\nsub new { my $c = shift; return bless {}, $c }\nsub label { return 'x' }\n1;\n")
        .unwrap();
    let path = CanonicalPath::resolve(inc.join("Dep.pm"));
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    module_cache::init_schema(&conn).unwrap();
    let land = |rows: Option<&rusqlite::Connection>| -> ModuleIndex {
        let idx = ModuleIndex::new_for_test();
        idx.set_search_roots_for_test(&[inc.clone()]);
        idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
        idx.wait_idle();
        let map = idx.dependency_map().expect("a published map");
        let mut parser = crate::index::module_resolver::create_parser();
        assert!(idx.land_module(rows, &map, "Dep", &mut parser).1.is_some(), "Dep lands");
        idx
    };
    let recorded = |idx: &ModuleIndex| idx.core.freshness.fingerprint_of(path.as_path());

    let cold = land(Some(&conn));
    let fp = recorded(&cold).expect("a landed dependency is recorded");
    let persisted = module_cache::load_surface(&conn, &path.to_string_lossy()).expect("the row's surface");
    assert_eq!(fp, surface_fingerprint(&persisted), "the record is the row's projection");

    assert_eq!(recorded(&land(Some(&conn))), Some(fp), "a landing from the row records what the row holds");
    assert_eq!(recorded(&land(None)), Some(fp), "a landing with no store projects the same surface");

    cold.mark_doc_open(path.as_path());
    cold.record_and_dirty_value(path.as_path(), Surface::default(), || None, SurfaceWrite::OpenDoc);
    assert_ne!(recorded(&cold), Some(fp), "the open buffer owns the record");
    assert!(cold.mark_doc_closed(path.as_path()).reconcile(&cold).is_some(), "closing reconciles a dependency too");
    assert_eq!(recorded(&cold), Some(fp), "and hands the record back to the disk state");

    cold.core.retire_dependency(&path);
    assert_eq!(recorded(&cold), None, "a retired landing leaves no record");
    let _ = std::fs::remove_dir_all(&base);
}

/// A project file that answers an ask names things too: an open script
/// that uses a project class reaches that class's installed parent through
/// it, with the class's own file never opened.
#[test]
fn a_project_file_that_answers_is_descended_from() {
    use crate::build::dependency_map::Ask;
    use crate::model::file_analysis::{CrossFileLookup, FileRole};
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "project-descent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["inc/Installed", "proj/lib/Shop"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("inc/Installed/Base.pm"), "package Installed::Base;\nsub connect { 1 }\n1;\n").unwrap();
    let src = "package Shop::Schema;\nuse parent 'Installed::Base';\n1;\n";
    let mine = base.join("proj/lib/Shop/Schema.pm");
    std::fs::write(&mine, src).unwrap();

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("inc")]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    let mut parser = crate::index::module_resolver::create_parser();
    let tree = parser.parse(src, None).unwrap();
    idx.register_workspace_module(mine, Arc::new(crate::build::builder::build(&tree, src.as_bytes())));

    idx.request(Ask::Name("Shop::Schema".into()));
    idx.wait_idle();
    let parent = CanonicalPath::resolve(base.join("inc/Installed/Base.pm"));
    assert_eq!(idx.file_role(&parent), Some(FileRole::Dependency), "the project class's parent lands");
    let _ = std::fs::remove_dir_all(&base);
}

/// "Isn't installed" needs an answer and someone who could give it: with no
/// `perl` to name its `@INC`, a name nothing places may well be installed.
#[test]
fn not_installed_needs_a_map_that_sees_what_is() {
    use crate::build::dependency_map::{Ask, DependencyMap};
    for (map, says) in [(DependencyMap::empty(), true), (DependencyMap::empty().without_installed(), false)] {
        let idx = ModuleIndex::new_for_test();
        idx.core.publish_dependency_map(Arc::new(map));
        idx.set_workspace_root(None);
        assert!(!idx.is_not_installed("NotHere"), "nobody looked yet");
        idx.request(Ask::Name("NotHere".into()));
        idx.wait_idle();
        assert_eq!(idx.is_not_installed("NotHere"), says);
    }
}

/// A name a project file holds is the project's answer: the tier neither
/// locates nor parses the installed twin the slot would never pick. When the
/// project file goes, the ask reopens and the installed copy lands.
#[test]
fn a_name_the_project_holds_is_answered_without_the_tier() {
    use crate::build::dependency_map::Ask;
    use crate::model::file_analysis::{CrossFileLookup, FileRole};
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "d5-project-answers-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["inc", "proj/lib"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    let src = "package Twin;\nsub t { 1 }\n1;\n";
    std::fs::write(base.join("inc/Twin.pm"), src).unwrap();
    let mine = base.join("proj/lib/Twin.pm");
    std::fs::write(&mine, src).unwrap();

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("proj/lib"), base.join("inc")]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    let mut parser = crate::index::module_resolver::create_parser();
    let tree = parser.parse(src, None).unwrap();
    idx.register_workspace_module(mine.clone(), Arc::new(crate::build::builder::build(&tree, src.as_bytes())));

    idx.request(Ask::Name("Twin".into()));
    idx.wait_idle();
    let installed = CanonicalPath::resolve(base.join("inc/Twin.pm"));
    assert_eq!(idx.def_candidates("Twin", Acquire::Land).len(), 1, "only the project's file answers");
    assert_eq!(idx.file_role(&installed), None, "the installed twin is not landed");
    assert_eq!(idx.core.asked.get(&Ask::Name("Twin".into())).map(|e| e.1), Some(Outcome::Landed));

    std::fs::remove_file(&mine).unwrap();
    idx.unregister_workspace_path(&mine);
    idx.request(Ask::Name("Twin".into()));
    idx.wait_idle();
    assert_eq!(idx.get_cached("Twin", Acquire::Land).map(|c| c.path.clone()), Some(installed.clone()), "the reopened ask lands the installed copy");
    assert_eq!(idx.file_role(&installed), Some(FileRole::Dependency));
    let _ = std::fs::remove_dir_all(&base);
}

/// Shadowing goes by the file a load would find. `lib/My/Extras.pm` and a
/// thousand-package declarations file both say `package Installed::Thing;`,
/// and neither sits at `Installed/Thing.pm`: the installed module still
/// lands, takes the slot, and answers first, with what they add behind it.
/// A patched copy at the module's own path still hides it.
#[test]
fn only_a_file_at_the_module_s_path_hides_an_installed_one() {
    use crate::model::file_analysis::{CrossFileLookup, FileRole, PackVisibility, ScopedLookup};
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!(
        "path-shadowing-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for d in ["inc/Installed", "inc/Extras", "proj/lib/My", "proj/patched/Installed", "proj/patched/Only", "proj/a"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("inc/Installed/Thing.pm"), "package Installed::Thing;\nsub theirs { 1 }\n1;\n").unwrap();
    std::fs::write(base.join("inc/Extras/Base.pm"), "package Extras::Base;\nsub b { 1 }\n1;\n").unwrap();
    let installed = CanonicalPath::resolve(base.join("inc/Installed/Thing.pm"));

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("proj/lib"), base.join("inc")]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    idx.reads_wait_for_landings();
    let mut parser = crate::index::module_resolver::create_parser();
    let mut register = |rel: &str, src: &str| {
        let path = base.join(rel);
        std::fs::write(&path, src).unwrap();
        let tree = parser.parse(src, None).unwrap();
        idx.register_workspace_module(path.clone(), Arc::new(crate::build::builder::build(&tree, src.as_bytes())));
        CanonicalPath::resolve(path)
    };
    let extras = register(
        "proj/lib/My/Extras.pm",
        "package Installed::Thing;\nour @ISA = ('Extras::Base');\nsub ours { 1 }\npackage My::Extras;\n1;\n",
    );

    // Nothing asked yet: a read of the name lands the installed file before
    // it answers.
    let paths = |c: Vec<Arc<CachedModule>>| c.iter().map(|m| m.path.clone()).collect::<Vec<_>>();
    assert_eq!(paths(idx.def_candidates("Installed::Thing", Acquire::Land)), [installed.clone(), extras.clone()]);
    assert_eq!(idx.get_cached("Installed::Thing", Acquire::Land).map(|c| c.path.clone()), Some(installed.clone()));
    assert_eq!(idx.file_role(&installed), Some(FileRole::Dependency));

    // An asker's own search path ranks `lib/` first, and still finds the
    // installed file first; what the project adds is found too.
    let asker = build_fa("package App;\n1;\n");
    let scoped = ScopedLookup::for_origin(&idx, &asker, None, PackVisibility::Host);
    assert_eq!(paths(scoped.visible_def_candidates("Installed::Thing", Acquire::Land)), [installed.clone(), extras.clone()]);
    let holder = |sub: &str| crate::model::file_analysis::declaration_of(&scoped, "Installed::Thing", sub).map(|at| at.module.path.clone());
    assert_eq!(holder("theirs"), Some(installed.clone()));
    assert_eq!(holder("ours"), Some(extras.clone()));

    // The file that adds to the package is still descended from.
    idx.wait_idle();
    let parent = CanonicalPath::resolve(base.join("inc/Extras/Base.pm"));
    assert_eq!(idx.file_role(&parent), Some(FileRole::Dependency), "the parent the project's file names lands");

    // A copy where the module would be, under a root nobody names: a load
    // finds the installed one. A script that names the root makes it the
    // patched copy that hides the module, and takes that back when it goes.
    let slot = || idx.get_cached("Installed::Thing", Acquire::Land).map(|c| c.path.clone());
    let patched = register("proj/patched/Installed/Thing.pm", "package Installed::Thing;\nsub theirs { 2 }\n1;\n");
    assert_eq!(slot(), Some(installed.clone()));
    assert_eq!(idx.def_candidates("Installed::Thing", Acquire::Land).first().map(|c| c.path.clone()), Some(installed.clone()));
    let script = register("proj/run.pl", "use lib 'patched';\nuse Installed::Thing;\n");
    assert_eq!(slot(), Some(patched.clone()));
    // A second file naming it keeps it known when the first goes.
    let second = register("proj/again.pl", "use lib 'patched';\n");
    idx.unregister_workspace_path(script.as_path());
    assert_eq!(slot(), Some(patched.clone()));
    register("proj/again.pl", "print 1;\n");
    assert_eq!(slot(), Some(installed.clone()));
    register("proj/again.pl", "use lib 'patched';\n");
    assert_eq!(slot(), Some(patched.clone()));
    idx.unregister_workspace_path(second.as_path());
    idx.unregister_workspace_path(patched.as_path());
    assert_eq!(slot(), Some(installed));

    // Nobody installed it: the project's copy answers from where it is.
    let alone = register("proj/patched/Only/Here.pm", "package Only::Here;\nsub h { 1 }\n1;\n");
    let adds = register("proj/a/Adds.pm", "package Only::Here;\nsub more { 1 }\n1;\n");
    assert_eq!(idx.get_cached("Only::Here", Acquire::Land).map(|c| c.path.clone()), Some(alone.clone()));
    assert_eq!(paths(idx.def_candidates("Only::Here", Acquire::Land)), [alone, adds], "the copy comes before a file that only opens the package");
    let _ = std::fs::remove_dir_all(&base);
}

/// `use lib "$Bin/../../Kernel/cpan-lib"`: the copy a project ships hides the
/// installed one, whichever of the line and the copy is read first, and only
/// while a line names its folder.
#[test]
fn a_computed_lib_root_makes_the_shipped_copy_the_loaded_one() {
    use crate::model::file_analysis::{PackVisibility, ScopedLookup};
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!("computed-lib-root-{:010}", std::process::id()));
    for d in ["inc/Shipped", "proj/bin", "proj/Kernel/cpan-lib/Shipped", "proj/Kernel/System", "proj/t/cpan-lib/Shipped"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("inc/Shipped/Box.pm"), "package Shipped::Box;\nsub item { 1 }\n1;\n").unwrap();
    let installed = CanonicalPath::resolve(base.join("inc/Shipped/Box.pm"));

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("inc")]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    idx.reads_wait_for_landings();
    let mut parser = crate::index::module_resolver::create_parser();
    let mut register = |rel: &str, src: &str| {
        let path = base.join(rel);
        std::fs::write(&path, src).unwrap();
        let tree = parser.parse(src, None).unwrap();
        idx.register_workspace_module(path.clone(), Arc::new(crate::build::builder::build(&tree, src.as_bytes())));
        CanonicalPath::resolve(path)
    };
    let slot = || idx.get_cached("Shipped::Box", Acquire::Land).map(|c| c.path.clone());
    let copy = "package Shipped::Box;\nsub item { 2 }\n1;\n";
    let names_it = "use lib \"$Bin/../Kernel/cpan-lib\";\nuse Shipped::Box;\n";

    // The copy, then the line that names its folder, then no such line.
    let shipped = register("proj/Kernel/cpan-lib/Shipped/Box.pm", copy);
    assert_eq!(slot(), Some(installed.clone()));
    let script = register("proj/bin/app.pl", names_it);
    assert_eq!(slot(), Some(shipped.clone()));
    register("proj/bin/other.pl", names_it);
    idx.unregister_workspace_path(script.as_path());
    assert_eq!(slot(), Some(shipped.clone()), "another script still names it");
    register("proj/bin/other.pl", "use lib \"$Bin/../..\";\n");
    assert_eq!(slot(), Some(installed.clone()), "a path that fixes no folder's name names none");

    // The line, then the copy.
    idx.unregister_workspace_path(shipped.as_path());
    let script = register("proj/bin/app.pl", names_it);
    assert_eq!(slot(), Some(installed.clone()));
    let shipped = register("proj/Kernel/cpan-lib/Shipped/Box.pm", copy);
    assert_eq!(slot(), Some(shipped.clone()));

    // For the script itself the folder comes before `@INC`, and of two that
    // fit, the nearer one comes first.
    let near = register("proj/t/cpan-lib/Shipped/Box.pm", copy);
    let its_own = "use lib \"$Bin/cpan-lib\";\nuse Shipped::Box;\n";
    let test = register("proj/t/x.t", its_own);
    let first_for = |path: &CanonicalPath, src: &str| {
        ScopedLookup::for_origin(&idx, &build_fa(src), Some(path), PackVisibility::Host)
            .visible_def_candidates("Shipped::Box", Acquire::Land)
            .first()
            .map(|c| c.path.clone())
    };
    assert_eq!(first_for(&script, names_it), Some(shipped));
    assert_eq!(first_for(&test, its_own), Some(near));
    let _ = std::fs::remove_dir_all(&base);
}

/// A front door claiming a path the tier landed first keeps the path's
/// feed record: the record describes the file, and the project's stripped
/// copy replays it. Dropping it on the claim left the file's handler
/// bridges behind, so a by-class handler walk never reached the file.
#[test]
fn a_claimed_landing_keeps_the_feed_its_stripped_copy_replays() {
    use crate::index::module_index::ModuleEdgeIndexes;
    use crate::model::file_analysis::RECEIVER_OWNED;
    let src = "package My::Emitter;\nuse parent 'Mojo::EventEmitter';\n\
               sub new { my $self = bless {}, shift; $self->on('ready', sub { 1 }); $self }\n";
    let whole = Arc::new(CachedModule::new(
        crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from("/fake/My/Emitter.pm")),
        Arc::new(build_fa(src)),
    ));
    let bridges = |edges: &ModuleEdgeIndexes| -> Vec<String> {
        edges
            .snapshot()
            .into_iter()
            .filter(|(map, _, _)| *map == "bridges")
            .map(|(_, key, _)| key)
            .collect()
    };
    let idx = ModuleIndex::new_for_test();
    idx.insert_cache("My::Emitter", Some(Arc::clone(&whole)));
    assert!(bridges(&idx.core.edges).iter().any(|k| k == RECEIVER_OWNED), "the landing bridges its handler");

    // The split workspace registration: names recorded from the whole copy,
    // then the stripped copy registered once its blob commits.
    let names = idx.workspace_feed_prestrip(&whole.path, &whole.analysis, &crate::model::surface::Surface::project(&whole.analysis));
    let mut stripped = (*whole.analysis).clone();
    stripped.evict_to(crate::model::file_analysis::Residency::Skeleton);
    let parts = super::WorkspaceRegistrationParts { arc: Arc::new(stripped), names, surface: None };
    idx.register_workspace_residency(whole.path.to_path_buf(), parts);
    assert!(
        bridges(&idx.core.edges).iter().any(|k| k == RECEIVER_OWNED),
        "the project's stripped copy lost the handler bridge"
    );
}

/// A file read by type queries (owners unsettled) and by listings (owners
/// settled) in turn is applied at most once each way: the settled copy
/// covers the unsettled reader, so alternating readers never re-clone.
#[test]
fn a_settled_gated_copy_serves_unsettled_readers() {
    use crate::index::module_index::gated_views::GatedViews;
    use crate::model::file_analysis::{GateVerdict, ViewVerdicts};
    let fa = Arc::new(build_fa("package Pkg;\n1;\n"));
    let views = GatedViews::default();
    let path = PathBuf::from("/fake/pkg.pm");
    let unsettled = ViewVerdicts { gates: vec![GateVerdict::Fires], receivers: None };
    let settled = ViewVerdicts { gates: vec![GateVerdict::Fires], receivers: Some(vec![Some("Mojo::UserAgent".into())]) };
    let applies = std::cell::Cell::new(0);
    for verdicts in [&unsettled, &settled, &unsettled, &settled, &unsettled] {
        views.applied(&path, 1, &fa, verdicts.clone(), || {
            applies.set(applies.get() + 1);
            fa.clone()
        });
    }
    assert_eq!(applies.get(), 2, "one unsettled apply, then one settled apply that serves both");
    let other_gates = ViewVerdicts { gates: vec![GateVerdict::Held], receivers: None };
    views.applied(&path, 1, &fa, other_gates, || {
        applies.set(applies.get() + 1);
        fa.clone()
    });
    assert_eq!(applies.get(), 3, "a different gate verdict is a different copy");
}

/// Deciding a gate types its receiver, a cross-file query, and one handler
/// walk views the same file many times: the verdicts are decided once until
/// the index moves, whichever view asks.
#[test]
fn a_gated_file_decides_its_gates_once_until_the_index_moves() {
    let idx = ModuleIndex::new_for_test();
    let module = |path: &str, src: &str| {
        Arc::new(CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from(path)),
            Arc::new(build_fa(src)),
        ))
    };
    idx.insert_cache("Mid", Some(module("/fake/Mid.pm", "package Mid;\nuse base 'DBIx::Class::Core';\n1;\n")));
    let leaf = module("/fake/Leaf.pm", "package Leaf;\nuse base 'Mid';\n__PACKAGE__->add_columns(qw/id name/);\n1;\n");
    idx.insert_cache("Leaf", Some(leaf.clone()));
    let decided = || idx.gated_views.gates.settles.load(std::sync::atomic::Ordering::Relaxed);

    idx.symbols_present(&leaf);
    idx.whole_present(&leaf);
    idx.bag_present(&leaf);
    idx.shown_gated_symbols(&leaf, "nam");
    assert_eq!(decided(), 1, "three views and a listing share one decision");

    idx.insert_cache("Mid", Some(module("/fake/Mid.pm", "package Mid;\n1;\n")));
    idx.symbols_present(&leaf);
    idx.whole_present(&leaf);
    assert_eq!(decided(), 2, "the index moved: decided once more");
}

/// A name one of a package's two files declares: the index says which, so
/// only B.pm, the answer, is read back.
#[test]
fn a_declaration_reads_back_only_the_file_declaring_it() {
    use crate::index::pack_bag_cache::PackBagCache;
    use crate::util::canonical_path::CanonicalPath;
    let sources = [
        ("/fake/defprefilter/A.pm", "package Shop;\nsub elsewhere { 1 }\n1;\n"),
        ("/fake/defprefilter/B.pm", "package Shop;\nsub hw_mapping { return { a => 1 } }\n1;\n"),
    ];
    let wanted = CanonicalPath::resolve(PathBuf::from(sources[1].0)).into_path_buf();
    let db = std::env::temp_dir().join(format!("defprefilter-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    crate::index::module_cache::init_schema(&conn).unwrap();

    let read_back: Arc<std::sync::Mutex<Vec<PathBuf>>> = Arc::default();
    let seen = Arc::clone(&read_back);
    let idx = ModuleIndex::new_for_test().with_bag_cache(Arc::new(PackBagCache::new(8 * 1024 * 1024, move |p: &std::path::Path, _want_bag: bool| {
        seen.lock().unwrap().push(p.to_path_buf());
        let (_, src) = sources.iter().find(|(s, _)| p.ends_with(s.trim_start_matches('/'))).unwrap();
        Ok(build_fa(src))
    })));
    for (p, src) in sources {
        let canon = CanonicalPath::resolve(PathBuf::from(p));
        crate::index::module_cache::shred_derived_rows(&conn, &canon.to_string_lossy(), "workspace", &build_fa(src).row_seeds().unwrap()).unwrap();
        register_stripped(&idx, PathBuf::from(p), build_fa(src));
    }
    let rows = db.clone();
    idx.set_ref_rows_opener(Arc::new(move || rusqlite::Connection::open(&rows).ok()));
    assert_eq!(idx.def_candidates("Shop", Acquire::Land).len(), 2, "fixture: both files declare Shop");

    let answer = crate::model::file_analysis::declaration_of(&idx, "Shop", "hw_mapping").map(|at| at.module.path.to_path_buf());
    assert_eq!(answer, Some(wanted.clone()));
    assert_eq!(*read_back.lock().unwrap(), [wanted]);
    let _ = std::fs::remove_file(&db);
}

/// A module name says whose file it loads from, so `use ‸` can rank the
/// project's own modules ahead of what it depends on.
#[test]
fn module_names_carry_the_role_of_their_file() {
    use crate::model::file_analysis::FileRole;
    let idx = ModuleIndex::new_for_test();
    crate::index::module_index::stub_index::insert_source(&idx, "Shop::Dep", "package Shop::Dep;\n1;\n");
    let src = "package Shop::Mine;\n1;\n";
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, src.as_bytes(), crate::build::plugin::plugin_registry(crate::model::conventions::PERL_LANGUAGE));
    idx.insert_workspace_for_test(PathBuf::from("/ws/lib/Shop/Mine.pm"), fa);
    let mut got = idx.complete_module_names("Shop");
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        [("Shop::Dep".to_string(), Some(FileRole::Dependency)), ("Shop::Mine".to_string(), Some(FileRole::Workspace))]
    );
}

/// A gather that misses a name the resolver has not answered yet is
/// partial and says which names it waits on, asking for each; once the
/// name lands it is found, and a name answered as missing is never pending.
#[test]
fn a_gather_names_what_it_read_before_it_landed() {
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!("pl-pending-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::create_dir_all(base.join("proj")).unwrap();
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("lib").join("Parent.pm"), "package Parent;\nsub p { 1 }\n1;\n").unwrap();
    std::fs::write(base.join("lib").join("Late.pm"), "package Late;\n1;\n").unwrap();

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("lib")]);
    let gather = |name: &str| idx.collect_pending(|| idx.get_cached(name, Acquire::Land).is_some());
    // A reader that waits, and whose time is up, goes without in the same way.
    let late = |limit| idx.waiting_for(limit, || idx.get_cached("Late", Acquire::Land).is_some());

    // The resolver lands nothing until it is told the workspace root, so
    // these reads come before any landing whichever thread runs first.
    assert_eq!(gather("Parent"), (false, vec!["Parent".to_string()]), "the miss waits on the resolver");
    assert_eq!(late(std::time::Duration::ZERO), (false, vec!["Late".to_string()]));

    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    assert_eq!(late(std::time::Duration::from_secs(60)), (true, vec![]));
    idx.wait_idle();
    assert_eq!(gather("Parent"), (true, vec![]), "the gather asked for it, so it landed");
    assert_eq!(gather("Not::Installed"), (false, vec![]), "a name the map places nowhere is missing, not partial");

    let _ = std::fs::remove_dir_all(&base);
}

/// A read split over threads gathers for the thread that asked: what another
/// thread went without is named there, and only while something gathers.
#[test]
fn a_read_on_another_thread_names_what_it_missed_to_the_asker() {
    use crate::index::module_index::ReadTerms;
    let base = std::env::temp_dir().join(format!("pl-split-gather-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::write(base.join("lib").join("Late.pm"), "package Late;\n1;\n").unwrap();
    let base = crate::util::canonical_path::CanonicalPath::resolve(base).into_path_buf();
    // The resolver lands nothing until it is told the workspace root.
    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("lib")]);
    let split = || {
        let terms = ReadTerms::of_this_thread();
        let read = || terms.on_this_thread(|| idx.get_cached("Late", Acquire::Land).is_some());
        let found = std::thread::scope(|s| s.spawn(read).join().unwrap());
        terms.close();
        found
    };
    assert_eq!(idx.collect_pending(split), (false, vec!["Late".to_string()]));
    let _ = std::fs::remove_dir_all(&base);
}

/// The parts of a walk split over threads ask on the walk's own budget, and
/// one refused for want of it leaves the walk's answer marked as short.
#[test]
fn a_part_of_a_walk_out_of_budget_marks_the_walk() {
    use crate::model::witnesses::{ResolutionSession, SharedWalk};
    let provider = parse_source_to_cached("package Prov;\nsub make { return bless {}, 'Res' }\n1;\n", "Prov");
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(provider.path.to_path_buf(), Arc::clone(&provider.analysis));
    let caller = parse_source_to_cached("package Caller;\nuse Prov;\n1;\n", "Caller");
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let split = |fuel| {
        let _s = ResolutionSession::enter_with_budget(Some(lookup), fuel);
        let walk = SharedWalk::of_the_open_session();
        let read = || walk.part(&idx, || caller.analysis.find_method_return_type("Prov", "make", Some(&idx), None));
        let answer = std::thread::scope(|s| s.spawn(read).join().unwrap());
        walk.close();
        (answer.and_then(|t| t.class_name().map(str::to_string)), ResolutionSession::degraded())
    };
    assert_eq!(split(0), (None, true));
    assert_eq!(split(100), (Some("Res".to_string()), false));
}

/// Every lookup of a method no class declares ends in Perl's root class. The
/// language says what that has, so the lookup waits for no `UNIVERSAL.pm`:
/// one landing in the middle of a check drops every answer it kept. A file
/// that names the class asks for it like any other.
#[test]
fn a_lookup_that_ends_in_the_root_class_reads_no_file_of_it() {
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!("pl-root-class-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::create_dir_all(base.join("proj")).unwrap();
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("lib").join("UNIVERSAL.pm"), "package UNIVERSAL;\nsub import { 1 }\n1;\n").unwrap();

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("lib")]);
    let plain = parse_source_to_cached("package Plain;\nsub new { bless {}, shift }\n1;\n", "File");
    let (can, pending) = idx.collect_pending(|| plain.analysis.resolve_method_in_ancestors("Plain", "can", Some(&idx)));
    assert!(matches!(can, Some(crate::model::file_analysis::MethodResolution::Root { .. })), "{can:?}");
    assert_eq!(pending, Vec::<String>::new());

    let names_it = parse_source_to_cached("UNIVERSAL->import;\n", "File");
    idx.request_demand_of(&names_it.analysis);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    idx.wait_idle();
    assert!(idx.get_cached("UNIVERSAL", Acquire::Land).is_some());
    let _ = std::fs::remove_dir_all(&base);
}

/// A class a dependency's sub returns lands when a read reaches it, not when
/// the dependency lands: a read that waits asks for it and blocks until it
/// lands.
#[test]
fn a_returned_class_lands_when_a_read_reaches_it() {
    use crate::util::canonical_path::CanonicalPath;
    let base = std::env::temp_dir().join(format!("pl-demand-descent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::create_dir_all(base.join("proj")).unwrap();
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("lib").join("Maker.pm"), "package Maker;\nsub make { return Made->new }\n1;\n").unwrap();
    std::fs::write(
        base.join("lib").join("Made.pm"),
        "package Made;\nsub new { bless {}, shift }\nsub name { my ($self) = @_; return Made->new }\n1;\n",
    )
    .unwrap();

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("lib")]);
    idx.set_workspace_root(Some(&crate::util::canonical_path::WorkspaceRoot::resolve(base.join("proj"))));
    idx.wait_idle();

    let src = "use Maker;\nmy $n = Maker->make->name;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    idx.request_demand_of(&fa);
    idx.wait_idle();
    assert!(idx.get_cached("Maker", Acquire::Land).is_some());
    assert!(
        idx.get_cached("Made", Acquire::Land).is_none(),
        "landing Maker does not descend into the class its sub returns"
    );

    // A one-shot run's reads wait in place: the read that reaches Made asks
    // for it, waits for the landing, and answers whole on its one pass.
    idx.reads_wait_for_landings();
    let answer = fa.inferred_type_via_bag_ctx("$n", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
    assert_eq!(answer, Some(InferredType::ClassName(ObjectOf::exactly("Made"))), "the read asked for Made and waited for it");
    assert!(idx.get_cached("Made", Acquire::Land).is_some());

    let _ = std::fs::remove_dir_all(&base);
}

/// A one-shot run's read resumes only once everything its landing asked for
/// has landed too: a parent landing behind the reader would move the epoch
/// its memos are kept under wherever the reader happened to be.
#[test]
fn a_one_shot_read_waits_for_what_its_landing_asks_for() {
    use crate::build::dependency_map::Ask;
    use std::sync::atomic::Ordering::Release;
    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[]);
    idx.set_workspace_root(None);
    idx.wait_idle();
    let kid = Ask::Name("Kid".to_string());
    let landing = |busy: bool| idx.core.queue.busy.store(busy, Release);

    landing(true);
    assert!(!idx.read_may_resume(&kid, true) && !idx.read_may_resume(&kid, false), "`Kid` is not answered yet");
    // `Kid` has landed, and the resolver is landing the parent it named.
    idx.core.asked.insert(kid.clone(), (idx.core.map_generation(), Outcome::Landed));
    assert!(!idx.read_may_resume(&kid, true), "a one-shot run waits for the parent");
    assert!(idx.read_may_resume(&kid, false), "a server's read has its answer");
    landing(false);
    assert!(idx.read_may_resume(&kid, true), "nothing is left to land");
}

/// A call nothing answers may give any value: the arm it stands in stays
/// open, in the sub's own file and read from another's stored answer.
#[test]
fn an_arm_that_calls_a_sub_nobody_has_stays_open() {
    let analyzed = |src: &str| {
        let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
        crate::build::builder::build(&tree, src.as_bytes())
    };
    let made = "package T;\nsub made { my ($x) = @_; return $x ? nosuch($x) : 1 }\n\
        sub start { my $e = shift; return made($e) }\n1;\n";
    let user = "package U;\nuse T;\nsub start { my $e = shift; return T::made($e) }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    for (path, src) in [("/w/T.pm", made), ("/w/U.pm", user)] {
        idx.insert_workspace_for_test(path.into(), analyzed(src));
    }
    let start = |src: &str| {
        let answer = analyzed(src).sub_return_type_at_arity_ctx("start", crate::model::witnesses::ArgCount::Exactly(1), Some(&idx));
        answer.map(|t| crate::model::file_analysis::format_type_shape(&t))
    };
    assert_eq!(start(made).as_deref(), Some("Numeric|…"));
    assert_eq!(start(user).as_deref(), Some("Numeric|…"));
}

/// Methods that call each other round, each wrapping the arguments it was
/// given in one more hash, through `n` subclasses, each in a file of its own: the
/// calls of one file are filled inside the fill of another's, and one met
/// there still comes round to the call it was met under. Missing that, two
/// classes cost seventeen times what one does.
#[test]
fn a_call_met_in_an_inner_fill_comes_round_too() {
    use crate::util::query_budget::{self as budget, Budgets};
    let analyzed = |src: &str| {
        let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
        crate::build::builder::build(&tree, src.as_bytes())
    };
    const META: &str = r#"
package Meta;
sub start {
    my $class = shift;
    return $class->build(package => @_);
}
sub build {
    my $class = shift;
    my $options = @_ == 1 ? $_[0] : {@_};
    return $class->fresh($options) if $class eq 'Meta';
    return $options;
}
sub fresh {
    my $class = shift;
    return Meta->start($class)->object(@_) if $class ne 'Meta';
    my $options = @_ == 1 ? $_[0] : {@_};
    return bless { package => $options->{package} }, $class;
}
sub object {
    my $class = shift;
    return $class->build(@_);
}
1;
"#;
    let work = |n: usize| {
        let idx = ModuleIndex::new_for_test();
        let file = |name: &str| std::path::PathBuf::from(format!("/m/{name}.pm"));
        idx.insert_workspace_for_test(file("Meta"), analyzed(META));
        let mut parent = "Meta".to_string();
        for i in 1..=n {
            let src = format!(
                r#"package Meta{i};
use parent '{parent}';
sub object {{
    my $self = shift;
    my $params = @_ == 1 ? $_[0] : {{@_}};
    my $object = $self->SUPER::object($params);
    return $object;
}}
1;
"#
            );
            parent = format!("Meta{i}");
            idx.insert_workspace_for_test(file(&parent), analyzed(&src));
        }
        let fa = analyzed(&format!("my $m = {parent}->start(package => 'X');\n$m;\n"));
        let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 1, column: 0 });
        budget::with_budgets(Budgets::UNBOUNDED, || {
            let _session = crate::model::witnesses::ResolutionSession::enter(Some(&idx));
            let _query = budget::enter();
            fa.inferred_type_via_bag_ctx("$m", at, Some(&idx));
            budget::used().work
        })
    };
    // 32,052 with the round seen; one class costs 6,896, and seventeen times
    // that is 117,232
    let two = work(2);
    assert!((1_000..45_000).contains(&two), "{two} for two classes");
}

/// A system recorded for another file's ask can hold a frame it set aside
/// (the method's body names the free receiver): the row copies it out, and
/// the recording run forgets it with its own unknowns, so the asker's
/// question closes every name it opened.
#[test]
fn a_recorded_system_holding_a_set_aside_frame_leaves_none_behind() {
    let cart = parse_source_to_cached(
        "package Cart;\n\
         sub new { my ($class, %a) = @_; return bless { lines => [], discounts => [], %a }, $class }\n\
         sub subtotal { my ($self) = @_; my $sum = 0; $sum += $_->{item}->price * $_->{quantity} for @{ $self->{lines} }; return $sum }\n\
         sub totals {\n    my ($self) = @_;\n    my $subtotal = $self->subtotal;\n    my $discount = 0;\n    \
         $discount += $_->amount_off($subtotal) for @{ $self->{discounts} };\n    \
         return { subtotal => $subtotal, discount => $discount, total => round_cents($subtotal - $discount) };\n}\n\
         sub round_cents { my ($n) = @_; return sprintf('%.2f', $n) + 0 }\n1;\n",
        "Cart",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(cart.path.to_path_buf(), Arc::clone(&cart.analysis));
    let src = "use Cart;\nmy $t = Cart->new(currency => 'EUR')->totals;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    // Twice: the first ask records the row, the second reads it.
    for _ in 0..2 {
        let t = fa.inferred_type_via_bag_ctx("$t", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
        assert!(matches!(t, Some(InferredType::HashWithKeys { .. })), "totals answers its hash: {t:?}");
    }
}

/// A write recorded on the free receiver lands, once the reader closes the
/// receiver, as the registry lays it there: an object takes the write and
/// stays the object, even when the value written is the object itself.
#[test]
fn a_stored_self_store_on_the_receiver_reads_the_object() {
    let tw = parse_source_to_cached(
        "package Tw;\nsub new { my ($class) = @_; my $self = bless {}, $class; $self->{twig} = $self; return $self }\n1;\n",
        "Tw",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(tw.path.to_path_buf(), Arc::clone(&tw.analysis));
    let src = "use Tw;\nmy $t = Tw->new;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    for _ in 0..2 {
        let t = fa.inferred_type_via_bag_ctx("$t", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Tw"), "Tw->new reads the object: {t:?}");
    }
}

/// A delegation (`handles => [qw(totals)]`) runs the far member on its own
/// class: the delegating object is not the `$self` that member reads.
#[test]
fn a_delegated_member_reads_its_own_class_as_self() {
    let cart = parse_source_to_cached(
        "package Cart;\nsub new { bless {}, shift }\nsub label { 'cart' }\nsub totals { my ($self) = @_; return { label => $self->label } }\n1;\n",
        "Cart",
    );
    let customer = parse_source_to_cached(
        "package Customer;\nuse Moo;\nuse Types::Standard qw(InstanceOf);\nhas cart => ( is => 'ro', handles => [qw(totals)], isa => InstanceOf ['Cart'] );\n1;\n",
        "Customer",
    );
    for rows in [true, false] {
        let idx = if rows { ModuleIndex::new_for_test() } else { ModuleIndex::new_for_test() };
        idx.register_workspace_module(cart.path.to_path_buf(), Arc::clone(&cart.analysis));
        idx.register_workspace_module(customer.path.to_path_buf(), Arc::clone(&customer.analysis));
        let src = "use Customer;\nmy $t = Customer->new->totals;\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$t", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
            let label = t.as_ref().and_then(|t| t.key_value("label")).flatten();
            assert!(label == Some(InferredType::text("cart")), "rows {rows}: totals reads Cart's label: {t:?}");
        }
    }
}

/// A call whose lookup never reads the receiver (`shift->SUPER::new`,
/// `shift->Parent::new`) hands a stored system's free receiver on: the
/// parent's constructor blesses into the class the reader passed.
#[test]
fn a_parent_call_in_a_stored_system_hands_its_receiver_on() {
    for call in ["SUPER::new", "Ee::new"] {
        let bb = parse_source_to_cached("package Bb;\nsub new { my $class = shift; bless {}, ref $class || $class }\n1;\n", "Bb");
        let ee = parse_source_to_cached("package Ee;\nuse parent -norequire, 'Bb';\n1;\n", "Ee");
        let ww = parse_source_to_cached(
            &format!("package Ww;\nuse parent -norequire, 'Ee';\nsub new {{ my $self = shift->{call}(@_); return $self }}\n1;\n"),
            "Ww",
        );
        let idx = ModuleIndex::new_for_test();
        for m in [&bb, &ee, &ww] {
            idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
        }
        let src = "use Ww;\nmy $w = Ww->new(minion => 1);\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$w", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
            assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Ww"), "{call}: {t:?}");
        }
    }
}

/// A constructor that stores itself in its own slot after writes laid in a
/// loop (XML::Twig's `new`: `$self->{twig} = $self`) answers its class
/// through a stored row as through the file.
#[test]
fn a_self_store_after_loop_writes_answers_with_rows_on() {
    let tw = parse_source_to_cached(
        "package Tw;\nsub new { my ($class) = @_; my $self = bless {}, $class; $self->{h} = 1; foreach my $tag (@tags) { $self->{k}->{$tag} = 1; } $self->{twig} = $self; }\n1;\n",
        "Tw",
    );
    for rows in [false, true] {
        let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
        let idx = if rows { ModuleIndex::keeping_rows_for_test(Arc::clone(&kept)) } else { ModuleIndex::new_for_test() };
        idx.register_workspace_module(tw.path.to_path_buf(), Arc::clone(&tw.analysis));
        let src = "use Tw;\nmy $t = Tw->new;\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$t", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
            assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Tw"), "rows {rows}: {t:?}");
        }
    }
}

/// A slot another file's sub writes from its parameter (`set_child`'s
/// `$s->{child} = $v`) reads open at a reader of the slot, through a stored
/// row as through the file: the class written elsewhere stays beside it.
#[test]
fn a_slot_written_from_a_parameter_reads_open_with_rows_on() {
    let xb = parse_source_to_cached(
        "package XB;\nsub new { my ($c, %a) = @_; return bless { %a }, $c }\nsub init_obj { my ($self) = @_; $self->{child} = XB->new; return $self }\nsub set_child { my ($s, $v) = @_; $s->{child} = $v; return $s }\n1;\n",
        "XB",
    );
    for rows in [false, true] {
        let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
        let idx = if rows { ModuleIndex::keeping_rows_for_test(Arc::clone(&kept)) } else { ModuleIndex::new_for_test() };
        idx.register_workspace_module(xb.path.to_path_buf(), Arc::clone(&xb.analysis));
        let src = "use XB;\nmy $o = XB->new; XB::init_obj($o); my $p = $o->{child};\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$p", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
            assert_eq!(t, Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("XB"))), Beside::Anything)), "rows {rows}");
        }
    }
}

/// The answer of `$var` at `point` in `src`, read against `deps` through the
/// rows their bodies are stored as, and the rows it left kept.
fn read_through_rows(deps: &[&Arc<CachedModule>], src: &str, var: &str, point: tree_sitter::Point) -> (Option<InferredType>, InMemory) {
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    read_built_through_rows(deps, &crate::build::builder::build(&tree, src.as_bytes()), var, point)
}

fn read_built_through_rows(deps: &[&Arc<CachedModule>], fa: &FileAnalysis, var: &str, point: tree_sitter::Point) -> (Option<InferredType>, InMemory) {
    let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
    let idx = ModuleIndex::keeping_rows_for_test(Arc::clone(&kept));
    for m in deps {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    let t = fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(point), Some(&idx));
    let rows = std::mem::take(&mut *kept.lock().unwrap());
    (t, rows)
}

/// `$obj->$m` in a dependency's sub, where `$m` is what the caller passes:
/// the row keeps the call open, and each reader looks its own name up.
#[test]
fn a_method_named_by_an_argument_is_looked_up_by_the_reader() {
    let row = parse_source_to_cached("package Row;\nsub new { bless {}, shift }\nsub age { 1 }\nsub name { 'kim' }\n1;\n", "Row");
    let lib = parse_source_to_cached("package Lib;\nsub call { my ($obj, $m) = @_; return $obj->$m }\n1;\n", "Lib");
    let read = |m: &str| {
        let src = format!("use Row;\nuse Lib;\nmy $got = Lib::call(Row->new, '{m}');\n1;\n");
        read_through_rows(&[&row, &lib], &src, "$got", tree_sitter::Point::new(3, 0)).0
    };
    assert_eq!(read("age"), Some(InferredType::Numeric));
    assert_eq!(read("name"), Some(InferredType::text("kim")));
    assert_eq!(read("no_such"), None);
}

/// `table()` puts the class it is called in on the rail `shelf`, under its
/// last name. `Shelf` reaches the rail, and `Store::same` answers what it is
/// handed, and `Store::row` what the rail has under the name it is handed.
const SHELF: &str = r#"
fn id() { "shelf" }
fn api() { 2 }
fn language() { "perl" }
fn triggers() { [ #{ Always: () } ] }
fn rails() { [ #{ name: "shelf", reached_from: ["Shelf"] } ] }
fn overrides() {
    [ #{ target: #{ Method: #{ class: "Store", name: "same" } }, returns: "$_[1]", reason: "what it is handed" },
      #{ target: #{ Method: #{ class: "Store", name: "row" } },
         returns: "my ($self, $name) = @_; return Shelf->$name", reason: "the class of that name" } ]
}
fn patterns() {
    [ #{ name: "table", query: `(method_call_expression method: (method) @verb (#eq? @verb "table"))` } ]
}
fn on_match(pattern, m) {
    let parts = m["package"].split("::");
    let name = parts[parts.len() - 1];
    let shelf = #{ Rail: "shelf" };
    let at = m.captures.verb.span;
    [
        #{ Method: #{ name: name, owner: shelf, span: at, selection_span: at, params: [], is_method: true,
                      return_type: m["package"] + "->new" } },
        #{ PluginNamespace: #{ id: "shelf", kind: "table", bridges: [shelf], entity_names: [name], decl_span: at } },
    ]
}
"#;

/// `$got` after `my $got = <call>;`, read against `files` (name, source)
/// built with the `SHELF` plugin and kept as rows.
fn got_with_shelf(files: &[(&str, &str)], call: &str) -> Option<InferredType> {
    let engine = Arc::new(crate::build::plugin::rhai_host::make_engine());
    let mut plugins = crate::build::plugin::PluginRegistry::new();
    plugins.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(SHELF, engine).expect("plugin loads")));
    let plugins = Arc::new(plugins);
    let build = |src: &str| {
        let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
        crate::build::builder::build_with_plugins(&tree, src.as_bytes(), Arc::clone(&plugins))
    };
    let files: Vec<Arc<CachedModule>> = files
        .iter()
        .map(|(name, src)| {
            let path = crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from(format!("/fake/{name}.pm")));
            Arc::new(CachedModule::new(path, Arc::new(build(src))))
        })
        .collect();
    let fa = build(&format!("use Store;\nuse App;\nmy $got = {call};\n1;\n"));
    read_built_through_rows(&files.iter().collect::<Vec<_>>(), &fa, "$got", tree_sitter::Point::new(3, 0)).0
}

const ARTIST: (&str, &str) = ("Artist", "package My::Artist;\nsub new { bless {}, shift }\n__PACKAGE__->table('artist');\n1;\n");
const DISC: (&str, &str) = ("Disc", "package My::Disc;\nsub new { bless {}, shift }\n__PACKAGE__->table('disc');\n1;\n");

/// What a plugin says a method returns may turn on what the call passes, and
/// the call may be in another file than the method.
#[test]
fn a_plugins_answer_reads_the_arguments_of_a_call_in_another_file() {
    let store = ("Store", "package Store;\nsub new { bless {}, shift }\nsub same { die_or(@_) }\n1;\n");
    let app = ("App", "package App;\nsub twice { my ($store, $v) = @_; return $store->same($v) }\n1;\n");
    let read = |call: &str| got_with_shelf(&[store, app], call);
    assert_eq!(read("Store->new->same('x')"), Some(InferredType::text("x")));
    assert_eq!(read("App::twice(Store->new, 'x')"), Some(InferredType::text("x")));
}

/// A sub in another file that calls a method on a rail answers what the rail
/// does, whichever file put it there.
#[test]
fn a_sub_in_another_file_finds_what_is_on_a_rail() {
    let app = ("App", "package App;\nsub first { return Shelf->Artist }\n1;\n");
    assert_eq!(got_with_shelf(&[ARTIST, app], "App::first()"), Some(InferredType::ClassName("My::Artist".into())));
}

/// A table many files add rows to is a rail: `Store::row` calls the method its
/// argument names, from a sub in a third file that hands the name on too.
#[test]
fn a_rail_is_a_table_every_file_adds_rows_to() {
    let store = ("Store", "package Store;\nsub new { bless {}, shift }\nsub row { die_or(@_) }\n1;\n");
    let app = ("App", "package App;\nsub pick { my ($store, $name) = @_; return $store->row($name) }\n1;\n");
    let read = |call: &str| got_with_shelf(&[ARTIST, DISC, store, app], call);
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    assert_eq!(read("Store->new->row('Artist')"), class("My::Artist"));
    assert_eq!(read("App::pick(Store->new, 'Disc')"), class("My::Disc"));
    assert_eq!(read("Store->new->row('Nobody')"), None);
}

/// `$q->{id} = one($c, $q)` reads one argument out of a list that also holds
/// `$q`, whose `id` is that same read. The argument it reads is all it needs:
/// waiting for the whole list, `id` and then all of `$q` would have no value,
/// and every use of what `mk` returns would be code that never runs.
#[test]
fn a_call_storing_into_the_hash_it_is_passed_reads_its_other_argument() {
    let u = parse_source_to_cached(
        "package U;\nsub mk { my ($c) = @_; my $q = { a => 1 }; $q->{id} = one($c, $q); return (1, $q) }\nsub one { my ($t) = @_; return $t }\n1;\n",
        "U",
    );
    let (id, _) = read_through_rows(&[&u], "use U;\nmy ($p, $q) = U::mk('x'); my $id = $q->{id};\n1;\n", "$id", tree_sitter::Point::new(2, 0));
    assert_eq!(id, Some(InferredType::text("x")));
}

/// The same, where the call reads another key of the hash: a part of the part
/// it reads is all it needs of either.
#[test]
fn a_call_storing_into_the_hash_it_is_passed_reads_another_key_of_it() {
    let u = parse_source_to_cached(
        "package U;\nsub mk { my ($c) = @_; my $q = { a => 1 }; $q->{b} = $c; $q->{id} = nm($c, $q); return (1, $q) }\nsub nm { my ($c, $s) = @_; return $s->{b} }\n1;\n",
        "U",
    );
    let (id, _) = read_through_rows(&[&u], "use U;\nmy ($p, $q) = U::mk('x'); my $id = $q->{id};\n1;\n", "$id", tree_sitter::Point::new(2, 0));
    assert_eq!(id, Some(InferredType::Open(Box::new(InferredType::text("x")), Beside::Anything)));
}

/// A call runs before the store around it, so what it is passed does not hold
/// that store: not under a nested key, in a list's slot or in a push, and not
/// where the store follows another like it, a branch or a loop.
#[test]
fn a_call_is_passed_its_container_as_it_stands_before_the_store() {
    for (body, read, part, gives) in [
        ("my $q = { a => 1 }; $q->{b} = $c; $q->{o}{id} = nm($c, $q)", "$s->{b}", "$q->{o}{id}", "'x'"),
        ("my $q = { o => { b => 1 } }; $q->{o}{id} = nm($c, $q)", "$s->{o}{b}", "$q->{o}{id}", "Numeric"),
        ("my $q = [ 'x' ]; push @$q, nm($c, $q)", "$s->[0]", "$q->[1]", "'x'"),
        ("my $q = [ 'x', 1 ]; $q->[1] = nm($c, $q)", "$s->[0]", "$q->[1]", "'x'"),
        ("my $q = { a => 1 }; $q->{id} = nm($c, $q); $q->{id2} = nm($c, $q)", "$s->{a}", "$q->{id2}", "Numeric"),
        ("my $q = { a => 1 }; $q->{x} = nm($c, $q) if $f; $q->{id} = nm($c, $q)", "$s->{a}", "$q->{id}", "Numeric"),
        ("my $q = { a => 1 }; for (1..3) { $q->{$_} = nm($c, $q) } $q->{id} = nm($c, $q)", "$s->{a}", "$q->{id}", "Numeric"),
        ("my $q = { a => 1 }; $q->{id} = U->can('nm')->($c, $q); $q->{id2} = $c->nm($q)", "$s->{a}", "$q->{a}", "Numeric"),
    ] {
        let u = parse_source_to_cached(
            &format!("package U;\nsub mk {{ my ($c, $f) = @_; {body}; return (1, $q) }}\nsub nm {{ my ($c, $s) = @_; return {read} }}\n1;\n"),
            "U",
        );
        let (id, _) = read_through_rows(&[&u], &format!("use U;\nmy ($p, $q) = U::mk('x'); my $id = {part};\n1;\n"), "$id", tree_sitter::Point::new(2, 0));
        let id = id.map(|t| crate::model::file_analysis::format_inferred_type(&t)).unwrap_or_default();
        assert_eq!(id.trim_end_matches("|…"), gives, "{body}");
    }
}

/// A call on the receiver inside a dependency's sub (`$c->box($v)`) is kept
/// in the row as the call, and each reader dispatches it on the receiver it
/// passes: a subclass in another file that overrides `box` answers through
/// the parent's row with its own `box`.
#[test]
fn a_call_on_the_receiver_is_kept_in_the_row_and_dispatched_by_the_reader() {
    use crate::model::witnesses::solver::stored::{StoredOp, StoredRow};
    let lib = parse_source_to_cached(
        "package Lib;\nsub mk { my ($c, $v) = @_; return $c->box($v) }\nsub box { my ($c, $v) = @_; return { v => $v } }\n1;\n",
        "Lib",
    );
    let sub = parse_source_to_cached("package Sub;\nuse parent -norequire, 'Lib';\nsub box { my ($c, $v) = @_; return [$v] }\n1;\n", "Sub");

    let (own, rows) = read_through_rows(&[&lib], "use Lib;\nmy $h = Lib->mk(1);\n1;\n", "$h", tree_sitter::Point::new(2, 0));
    let sends = |r: &StoredRow| matches!(r, StoredRow::System(s) if s.eqs.iter().any(|e| matches!(&e.op, StoredOp::Send { .. })));
    assert!(rows.iter().any(|((path, _), (_, r))| path.as_path() == &*lib.path && sends(r)), "Lib's `mk` row keeps the call on its receiver: {rows:?}");
    let Some(InferredType::HashWithKeys { keys, .. }) = &own else { panic!("Lib->mk(1) is the hash Lib's box builds: {own:?}") };
    let keys: Vec<_> = keys.iter().map(|(k, v)| (k.as_str(), v.as_deref().cloned())).collect();
    assert_eq!(keys, [("v", Some(InferredType::Numeric))]);

    let (over, _) = read_through_rows(&[&lib, &sub], "use Sub;\nmy $a = Sub->mk(1);\n1;\n", "$a", tree_sitter::Point::new(2, 0));
    let Some(InferredType::Sequence(items)) = &over else { panic!("Sub->mk(1) is the array Sub's box builds: {over:?}") };
    let items: Vec<InferredType> = items.slots().iter().map(|h| (**h).clone()).collect();
    assert_eq!(items, [InferredType::Numeric]);
}

/// A list a loop rebuilds element by element, its first value an exit that
/// answers nothing (`Ext->fetch`, a class no file declares): the exit is a
/// value nothing names inside the loop's equation, so the elements the loop
/// writes stay beside it.
#[test]
fn a_loop_over_an_exit_answering_nothing_reads_its_writes_with_rows_on() {
    let obj = parse_source_to_cached(
        "package Obj;\nsub new_from_hash { my ($class, $h) = @_; return bless $h, $class }\nsub _do_list_select { my ($class) = @_; my $objects = Ext->fetch(); foreach my $object (@$objects) { $object = $class->new_from_hash($object); } return $objects }\nsub get_all { my $class = shift; return @{$class->_do_list_select()} }\n1;\n",
        "Obj",
    );
    let prod = parse_source_to_cached("package Prod;\nuse parent -norequire, 'Obj';\n1;\n", "Prod");
    let src = "use Prod;\nmy @products = Prod->get_all;\nmy $b = $products[1];\n1;\n";
    let (t, _) = read_through_rows(&[&obj, &prod], src, "$b", tree_sitter::Point::new(3, 0));
    // `Prod|…`: the open arm already takes in an element that is missing.
    assert_eq!(t, Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Prod"))), Beside::Anything)));
}

/// The same loop when the exit is itself another file's row, which asks on
/// into a class no file declares (`Far->go`), or into a sub that calls
/// itself: closing what that question set aside leaves the loop this row
/// still holds to its own reader, so the elements it writes are read.
#[test]
fn a_question_asked_inside_a_row_closes_none_of_the_row_s_unknowns() {
    let obj = parse_source_to_cached(
        "package Obj;\nsub new_from_hash { my ($class, $h) = @_; return bless $h, $class }\nsub _do_list_select { my ($class) = @_; my $objects = Ext->fetch(); foreach my $object (@$objects) { $object = $class->new_from_hash($object); } return $objects }\nsub get_all { my $class = shift; return @{$class->_do_list_select()} }\n1;\n",
        "Obj",
    );
    let prod = parse_source_to_cached("package Prod;\nuse parent -norequire, 'Obj';\n1;\n", "Prod");
    let src = "use Prod;\nmy @products = Prod->get_all;\nmy $b = $products[1];\n1;\n";
    for (fetch, far) in [
        ("return Far->go($c)", "sub other { 1 }"),
        ("return Far::go(1)", "sub go { stop(@_) }\nsub stop { print 1; return $main::row if $main::done; return Far::go(2) }"),
    ] {
        let ext = parse_source_to_cached(&format!("package Ext;\nsub fetch {{ my $c = shift; {fetch} }}\n1;\n"), "Ext");
        let far = parse_source_to_cached(&format!("package Far;\n{far}\n1;\n"), "Far");
        let (t, _) = read_through_rows(&[&obj, &prod, &ext, &far], src, "$b", tree_sitter::Point::new(3, 0));
        assert_eq!(t, Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Prod"))), Beside::Anything)), "{fetch}");
    }
}

/// A constructor whose object a loop writes, then a call on a slot of it
/// (`$self->{LO}->Time`): the slot is anything, so the call is, and the
/// object it is written into stands. Read as nothing, the call would have
/// no value and `Lay->new` would never come back.
#[test]
fn a_call_on_a_slot_of_an_object_a_loop_writes_has_a_value_with_rows_on() {
    let lay = parse_source_to_cached(
        "package Lay;\nsub new { my ($type, %param) = @_; my $self = {%param}; bless($self, $type); for my $l (@main::D) { $self->{U} = 1; } $self->{T} = $self->{LO}->Time; return $self }\n1;\n",
        "Lay",
    );
    let src = "use Lay;\nmy $l = Lay->new;\n1;\n";
    let (t, _) = read_through_rows(&[&lay], src, "$l", tree_sitter::Point::new(2, 0));
    assert_eq!(t, Some(InferredType::ClassName(ObjectOf::exactly("Lay"))));
}

/// A call on a string that names a class (`$self->row_class->new`), and on
/// one a branch may not reach.
#[test]
fn a_call_on_a_string_naming_a_class_has_a_value_with_rows_on() {
    let row = parse_source_to_cached("package Row;\nsub new { my $class = shift; my $self = bless({}, $class); return $self }\n1;\n", "Row");
    let src = "use Tab;\nmy $r = Tab->new->add(1);\n1;\n";
    for body in ["$n = $s->row_class->new($s);", "unless ($n) { $n = $s->row_class->new($s); }"] {
        let tab = parse_source_to_cached(
            &format!("package Tab;\nsub new {{ my $class = shift; return bless({{}}, $class) }}\nsub row_class {{ return 'Row' }}\nsub add {{ my ($s, $x, $n) = @_; {body} return $n }}\n1;\n"),
            "Tab",
        );
        let (t, _) = read_through_rows(&[&tab, &row], src, "$r", tree_sitter::Point::new(2, 0));
        assert_eq!(t, Some(InferredType::ClassName(ObjectOf::exactly("Row"))), "{body}");
    }
}

/// A write whose value is still held (`$public->{id} = $t->id`, the call
/// filled later) steps to the unknown it was read from: the reader takes
/// no step there, and the answer is the hash the file builds, never the
/// least value.
#[test]
fn a_write_of_a_held_value_is_no_step_for_the_reader() {
    let u = parse_source_to_cached(
        "package U;\nsub fields { return { a => 1 } }\nsub make_two { my ($t) = @_; my $public = fields(); $public->{alias} = 'x'; my $private = { %$public }; $public->{id} = $t->id; $private->{id} = $t->id; return ($public, $private) }\n1;\n",
        "U",
    );
    let src = "use U;\nmy ($pub, $priv) = U::make_two(T->new);\nmy $x = $pub;\n1;\n";
    let (t, _) = read_through_rows(&[&u], src, "$x", tree_sitter::Point::new(3, 0));
    let Some(InferredType::HashWithKeys { keys, .. }) = &t else { panic!("the hash `make_two` builds: {t:?}") };
    let keys: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["a", "alias", "id"]);
}

/// A call on a value that names a class (`ref($self)->new`) is kept in the
/// row under that value, and the reader fills it as the class it names:
/// a subclass's copy is the subclass.
#[test]
fn a_call_on_a_ref_of_the_receiver_dispatches_on_the_class_it_names_with_rows_on() {
    let base = parse_source_to_cached(
        "package Base;\nsub new { my ($class, %args) = @_; return bless {%args}, $class }\nsub clone { my ($self) = @_; return ref($self)->new(%$self) }\n1;\n",
        "Base",
    );
    let sub = parse_source_to_cached("package Kid;\nuse parent -norequire, 'Base';\n1;\n", "Kid");
    let src = "use Kid;\nmy $twin = Kid->new(rate => 10)->clone;\n1;\n";
    let (t, _) = read_through_rows(&[&base, &sub], src, "$twin", tree_sitter::Point::new(2, 0));
    assert_eq!(t, Some(InferredType::ClassName(ObjectOf::exactly("Kid"))));
}

/// What a plugin's declaration says of the receiver (dbic.rhai: `all` hands
/// back its `row`s in list context) is kept in the row as an equation over
/// it, and the reader applies that to the receiver it passes: no decode of
/// the file, and the answer decoding gives.
#[test]
fn a_declared_answer_over_the_receiver_answers_with_rows_on() {
    use crate::model::witnesses::solver::stored::StoredRow;
    let rs = parse_source_to_cached("package DBIx::Class::ResultSet;\nsub new { bless {}, shift }\nsub all { my $self = shift; my $c = $self->{cache}; return @$c }\n1;\n", "DBIx::Class::ResultSet");
    let row = parse_source_to_cached("package DeepRow;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->table('deep');\n__PACKAGE__->has_many(kids => 'DeepRow');\n1;\n", "DeepRow");
    for rows in [false, true] {
        let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
        let idx = if rows { ModuleIndex::keeping_rows_for_test(Arc::clone(&kept)) } else { ModuleIndex::new_for_test() };
        for m in [&rs, &row] {
            idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
        }
        let src = "use DeepRow;\nmy $deep = bless {}, 'DeepRow';\nmy ($only) = $deep->kids->all;\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        // Twice: the first ask records the row, the second only reads it.
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$only", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx));
            assert_eq!(t.map(crate::model::file_analysis::format_inferred_type).as_deref(), Some("Hopefully<DeepRow>"), "rows {rows}");
        }
        if rows {
            let kept = kept.lock().unwrap();
            let of_rs: Vec<&StoredRow> = kept.iter().filter(|((p, k), _)| p.as_path() == &*rs.path && k.windows(3).any(|w| w == b"all")).map(|(_, (_, r))| r).collect();
            assert!(matches!(of_rs[..], [StoredRow::System(_)]), "the row of `all` is an equation: {of_rs:?}");
        }
    }
}

/// The contract answers for the callee the reader's dispatch found: a
/// subclass that overrides `all` with no contract answers from its body,
/// with rows on as with rows off.
#[test]
fn a_contract_less_override_answers_from_its_body_with_rows_on() {
    let rs = parse_source_to_cached("package DBIx::Class::ResultSet;\nsub new { bless {}, shift }\nsub all { my $self = shift; my $c = $self->{cache}; return @$c }\n1;\n", "DBIx::Class::ResultSet");
    let mine = parse_source_to_cached("package MyRs;\nuse parent -norequire, 'DBIx::Class::ResultSet';\nsub all { return 'all of them' }\n1;\n", "MyRs");
    for rows in [false, true] {
        let idx = if rows { ModuleIndex::new_for_test() } else { ModuleIndex::new_for_test() };
        for m in [&rs, &mine] {
            idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
        }
        let src = "use MyRs;\nmy $r = MyRs->new;\nmy $all = $r->all;\n1;\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        for _ in 0..2 {
            let t = fa.inferred_type_via_bag_ctx("$all", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx));
            assert_eq!(t, Some(InferredType::text("all of them")), "rows {rows}: MyRs::all answers from its body");
        }
    }
}

/// A row's question reaches the reader's index as the file asked it: a plain
/// sub is called with no receiver, so its first argument is what the caller
/// passed and never the sub's own class; a call passing a list of unknown
/// length may take any arm; and one call asked for a
/// scalar and for a list is two questions. Each value is read by a file that
/// never saw the call.
#[test]
fn a_question_kept_in_a_row_is_asked_as_the_file_asked_it() {
    let utils = parse_source_to_cached(
        "package Utils;\n\
sub make { my ($record, $global) = @_; my $user = $record->new(); return $user }\n\
sub pick { return 'none' unless @_; return [1] }\n\
sub ways { return wantarray ? (1, 2) : 'one' }\n1;\n",
        "Utils",
    );
    let problem = parse_source_to_cached(
        "package Problem;\nuse Utils;\n\
sub new { return bless {}, shift }\n\
sub init { my ($c, $record, $global) = @_; $c->{made} = Utils::make($record, $global); $c->{picked} = Utils::pick(@$global); return }\n\
sub both { my $one = Utils::ways(7); my ($first) = Utils::ways(7); return { one => $one, first => $first } }\n1;\n",
        "Problem",
    );
    let src = "package ShowMe;\nuse parent -norequire, 'Problem';\nsub go { my ($c) = @_; my $made = $c->{made}; my $picked = $c->{picked}; my $both = Problem::both(); my $one = $both->{one}; my $first = $both->{first};\nreturn 1 }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let idx = ModuleIndex::new_for_test();
    for m in [&utils, &problem] {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    // Twice: the first ask records the rows, the second only reads them.
    for _ in 0..2 {
        let at = |v| fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx)).map(format_type_shape);
        // `$record->new` on what the caller passed, not `Utils->new`.
        assert_eq!(at("$made").as_deref(), Some("unknown"));
        // `@$global` may be empty or not: `'none'` or `[1]`.
        assert_eq!(at("$picked").as_deref(), Some("Sequence<Numeric|…, unknown…>|'none'|…"));
        assert_eq!(at("$one").as_deref(), Some("'one'"));
        assert_eq!(at("$first").as_deref(), Some("Numeric"));
    }
}

/// A slot written from a call on itself is read again through its parent
/// class's row: the row hands the question back with the receiver it had, so
/// the reader meets the slot it is already reading and closes the loop. Under
/// any other receiver it is a new question, and what the loop writes is lost.
#[test]
fn a_slot_written_from_its_own_getter_keeps_that_write_with_rows_on() {
    let emitter = parse_source_to_cached("package Emitter;\nuse Mojo::Base -base;\n1;\n", "Emitter");
    let single = parse_source_to_cached(
        "package Single;\nsub parse { my $self = shift; my $multi = Multi->new(%$self); return $multi }\n1;\n",
        "Single",
    );
    let src = "package Message;\nuse Mojo::Base 'Emitter';\n\
has content => sub { Single->new };\n\
sub go { my $self = shift; $self->content($self->content->parse); my $content = $self->content;\nreturn $content }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let idx = ModuleIndex::new_for_test();
    for m in [&emitter, &single] {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    for read in ["the row stored", "the row read back"] {
        let t = fa.find_method_return_type("Message", "content", Some(&idx), Some(0));
        let arms = t.as_ref().map(InferredType::receiver_arms).unwrap_or_default();
        assert_eq!(arms, ["Multi", "Single"].map(|c| InferredType::ClassName(ObjectOf::exactly(c))), "{read}: the write and the default: {t:?}");
    }
}

/// `$o` of `Child->new(1)`, asked twice over stored rows, where `Child`'s
/// constructor hands its class up through `ref($i) || $i` and `SUPER::new`
/// and `Base`'s runs `asks` before it builds the object. Every answer must
/// have been kept as a row.
fn built_by_the_parent_s_constructor(asks: &str) -> [Option<InferredType>; 2] {
    let child = parse_source_to_cached(
        "package Child;\nuse base qw(Base);\n\
sub new { my $invocant = shift; my $class = ref($invocant) || $invocant; my $self = $class->SUPER::new(@_); return $self }\n1;\n",
        "Child",
    );
    let base = parse_source_to_cached(
        &format!(
            "package Base;\n\
sub new {{ my $invocant = shift; my $class = ref($invocant) || $invocant; my $d; {asks} my $object = $class->build($d); return $object }}\n\
sub build {{ my $invocant = shift; my $class = ref($invocant) || $invocant; return bless {{}}, $class }}\n1;\n"
        ),
        "Base",
    );
    let src = "use Child;\nmy $o = Child->new(1);\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let fa = crate::build::builder::build(&parser.parse(src, None).unwrap(), src.as_bytes());
    let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
    let idx = ModuleIndex::keeping_rows_for_test(Arc::clone(&kept));
    for m in [&base, &child] {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    let answers = [(); 2].map(|()| fa.inferred_type_via_bag_ctx("$o", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx)));
    let kept = kept.lock().unwrap();
    let decoded: Vec<_> = kept.iter().filter(|(_, (_, r))| matches!(r, crate::model::witnesses::solver::stored::StoredRow::Decode(_))).map(|((p, _), (_, r))| (p, r)).collect();
    assert!(decoded.is_empty(), "every answer is kept as a row: {decoded:?}");
    answers
}

/// A parent's constructor builds an object of the class it was called on:
/// the child's row holds a union over its free receiver, and once the
/// caller names it the arms are one class.
#[test]
fn a_class_handed_up_to_super_is_the_callers_class_with_rows_on() {
    for t in built_by_the_parent_s_constructor("") {
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Child"), "{t:?}");
    }
}

/// So it does when the constructor asks a method nobody declares, twice:
/// the second ask is answered by what the first one left, and the row
/// keeps both.
#[test]
fn a_method_nobody_declares_asked_twice_leaves_the_class_handed_up() {
    let asks = "if ($_[0]) { $d = Cache->store->get({ t => $class->DB_TABLE }) } elsif ($_[1]) { $d = Cache->store->get({ t => $class->DB_TABLE, n => 1 }) }";
    for t in built_by_the_parent_s_constructor(asks) {
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("Child"), "{t:?}");
    }
}

/// A hash written many times over, each write in a branch of its own: in
/// the stored answer each write's base is a union of every write before it,
/// so putting the closed ones in a name at a time joins each of those bases
/// again for each write.
#[test]
fn reading_a_row_of_many_writes_joins_each_base_once() {
    reads_a_row_of_writes(&|i| format!("Conf->value({i})"), 20, 15_000);
}

/// Each write reads the one before it, so what it writes waits for that one
/// as its base does.
#[test]
fn reading_a_row_of_chained_writes_joins_each_base_once() {
    reads_a_row_of_writes(&|i| format!("Conf->id($ctx->{{k{}}} || Conf->value({i}))", i.wrapping_sub(1)), 8, 7_000);
}

fn reads_a_row_of_writes(value: &dyn Fn(u32) -> String, writes_n: u32, most: u64) {
    let conf = parse_source_to_cached("package Conf;\nsub ctx { return { a => 1 } }\nsub value { return $_[1] ? 'x' : 2 }\nsub id { return $_[1] }\n1;\n", "Conf");
    let writes: String = (0..writes_n).map(|i| format!("    if ($_[{i}]) {{ $ctx->{{k{i}}} = {} }}\n", value(i))).collect();
    let loader = parse_source_to_cached(&format!("package Loader;\nuse Conf;\nsub load {{\n    my $ctx = Conf->ctx;\n{writes}    return $ctx;\n}}\n1;\n"), "Loader");
    let src = "use Loader;\nmy $c = Loader->load;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let idx = ModuleIndex::new_for_test();
    for m in [&conf, &loader] {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    let mut keys: Vec<String> = (0..writes_n).map(|i| format!("k{i}")).collect();
    keys.sort();
    let keys: Vec<String> = keys.iter().map(|k| format!("{k}?: Numeric|'x'")).collect();
    let want = format!("{{ a: Numeric, {} }}", keys.join(", "));
    // Twice: the second question alone is answered from the row.
    for _ in 0..2 {
        let t = fa.inferred_type_via_bag_ctx("$c", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
        assert_eq!(t.map(format_type_shape), Some(want.clone()));
    }
    let work = crate::util::query_budget::used().work;
    assert!(work < most, "reading the row took {work} steps");
}

/// A list another file's sub pushes its arguments onto (`add_kid`'s
/// `push @{ $s->{kids} }, @_`), read back through a stored row: Perl gives
/// the second `XB`; what `push` takes from `@_` is not followed back to the
/// caller, so the answer is anything, and still an answer.
#[test]
fn a_slot_list_pushed_from_arguments_reads_open_with_rows_on() {
    let xb = parse_source_to_cached(
        "package XB;\nsub new { my ($c, %a) = @_; return bless { %a }, $c }\nsub kids { @{ $_[0]{kids} || [] } }\nsub add_kid { my $s = shift; push @{ $s->{kids} }, @_; return $s }\n1;\n",
        "XB",
    );
    let src = "use XB;\nmy $o = XB->new; $o->add_kid(XB->new, XB->new); my ($a, $p) = $o->kids;\n1;\n";
    let (t, _) = read_through_rows(&[&xb], src, "$p", tree_sitter::Point::new(2, 0));
    assert_eq!(t, Some(InferredType::Unknown));
}

/// An argument the caller is still solving (`$x`, written in the loop that
/// passes it) goes into another file as `…`: the callee answers once for
/// every call, and no unknown of the caller's system comes back with the
/// answer.
#[test]
fn an_argument_still_being_solved_crosses_the_file_edge_as_the_top() {
    let xb = parse_source_to_cached(
        "package XB;\nsub new { bless {}, shift }\nsub two { return (3, 'x') }\nsub second { return $_[2] }\nsub third { return $_[3] }\nsub wrap { my ($s, $v) = @_; return [$v] }\nsub wrap_fn { return [$_[0]] }\n1;\n",
        "XB",
    );
    let src = "use XB;\nmy $o = XB->new;\nmy $x = 0;\nmy $y = 0;\nfor my $i (1 .. 3) { $x = $o->wrap($x); $y = XB::wrap_fn($y) }\nmy $done = 1;\n";
    // `wrap` saw `…` for `$v`, so the list it builds holds the top, never
    // the caller's recursive `[[…]]`: the price of the cut.
    for var in ["$x", "$y"] {
        let (t, _) = read_through_rows(&[&xb], src, var, tree_sitter::Point::new(5, 0));
        assert_eq!(t.map(format_type_shape).as_deref(), Some("Numeric|Sequence<unknown>"), "{var}");
    }
}

/// `ref $self` is a string that names the class, and a call on it in a loop
/// answers a value that takes the string in: another string beside it, or an
/// object of the class. `--check` stopped on each with "rank did not rise".
#[test]
fn a_loop_that_calls_a_method_on_a_ref_string_has_a_value_with_rows_on() {
    let leaf = parse_source_to_cached(
        "package Leaf;\nsub new { my $c = shift; return bless {}, $c }\nsub name { return 'abc' }\nsub same { my ($self) = @_; return $self }\n\
         sub by_name { my ($self, $c) = @_; my $x = ref($self); while ($c) { $x = $x->name; } return $x }\n\
         sub by_new { my ($self, $c) = @_; my $x = ref($self); while ($c) { $x = $x->new; } return $x }\n\
         sub by_same { my ($self, $c) = @_; my $x = ref($self); while ($c) { $x = $x->same; } return $x }\n\
         sub by_object { my ($self, $c) = @_; my $l = Leaf->new; my $x = ref($l); while ($c) { $x = $l if $c > 2; $x = $x->same; } return $x }\n1;\n",
        "Leaf",
    );
    for (sub, want) in [
        ("by_name", "String|'abc'|…"),
        ("by_new", "Leaf"),
        ("by_same", "Leaf"),
        ("by_object", "Leaf"),
    ] {
        let src = format!("use Leaf;\nmy $x = Leaf->new->{sub}(3);\n1;\n");
        let (t, _) = read_through_rows(&[&leaf], &src, "$x", tree_sitter::Point::new(2, 0));
        assert_eq!(t.map(format_type_shape).as_deref(), Some(want), "{sub}");
    }
}

/// `Foo::bar->x` calls Foo's own sub `bar`; `Foo::Bar->new` is the class
/// `Foo::Bar`, though Foo's parent has a sub `Bar`, which `Foo::Bar()` never
/// runs either.
#[test]
fn a_call_named_by_its_package_runs_that_packages_own_sub_with_rows_on() {
    let par = parse_source_to_cached("package Par;\nsub Bar { return bless {}, 'Wrong' }\n1;\n", "Par");
    let foo = parse_source_to_cached("package Foo;\nuse parent 'Par';\nsub bar { return bless {}, 'Thing' }\n1;\n", "Foo");
    let class = parse_source_to_cached("package Foo::Bar;\nsub new { return bless {}, shift }\n1;\n", "Foo::Bar");
    let thing = parse_source_to_cached("package Thing;\nsub go { return bless {}, 'Far' }\n1;\n", "Thing");
    let made = parse_source_to_cached(
        "package Made;\nsub far { return Foo::bar->go }\nsub class { return Foo::Bar->new }\nsub none { return Foo::Bar() }\n1;\n",
        "Made",
    );
    let read = |sub: &str| {
        let src = format!("use Made;\nmy $x = Made::{sub}();\n1;\n");
        read_through_rows(&[&par, &foo, &class, &thing, &made], &src, "$x", tree_sitter::Point::new(2, 0)).0
    };
    assert_eq!(read("far"), Some(InferredType::ClassName(ObjectOf::exactly("Far"))));
    assert_eq!(read("class"), Some(InferredType::ClassName(ObjectOf::exactly("Foo::Bar"))));
    assert_eq!(read("none"), None);
}

/// `Foo` may be a sub `Tool` exports or a class. With no such sub it is the
/// class, for a reader of the row too.
#[test]
fn a_class_an_import_list_names_is_still_a_class_with_rows_on() {
    let tool = parse_source_to_cached("package Tool;\nsub import { 1 }\n1;\n", "Tool");
    let made = parse_source_to_cached(
        "package Foo;\nsub new { return bless {}, shift }\npackage Made;\nuse Tool 'Foo';\nsub mk { return Foo->new }\n1;\n",
        "Made",
    );
    let (t, _) = read_through_rows(&[&tool, &made], "use Made;\nmy $x = Made::mk();\n1;\n", "$x", tree_sitter::Point::new(2, 0));
    assert_eq!(t, Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

/// `N::first($x)` passes no receiver, kept in a row or not: the row's call
/// asked it as a method of `N`, so the parameter read the package's name.
/// From `Encode::find_encoding` called through a second file.
#[test]
fn a_function_called_by_its_package_through_two_files_gets_its_own_arguments() {
    let lib = parse_source_to_cached(
        "package N;\nsub first { my ($x, $y) = @_; return $x }\nsub through { my ($x, $y) = @_; return first($x, $y) }\n\
         sub get { my ($class, $x) = @_; return $x }\nsub method { my ($x) = @_; return N->get($x) }\n1;\n",
        "N",
    );
    let mid = parse_source_to_cached(
        "package R;\nuse N;\nsub first { my ($c) = @_; return N::first($c, 1) }\nsub through { my ($c) = @_; return N::through($c) }\n\
         sub method { my ($c) = @_; return N::method($c) }\n1;\n",
        "R",
    );
    for package in ["N", "R"] {
        // The second parameter `first` is not passed is undef in the list it
        // is handed on in, and no reason for the call to answer nothing.
        for sub in ["first", "through", "method"] {
            let src = format!("use N;\nuse R;\nmy $x = {package}::{sub}('u');\n1;\n");
            let (t, _) = read_through_rows(&[&lib, &mid], &src, "$x", tree_sitter::Point::new(3, 0));
            assert_eq!(t, Some(InferredType::text("u")), "{package}::{sub}");
        }
    }
}

/// A sub that tests how many arguments it got still returns the one it was
/// given to a caller in another file, whichever way it names it.
#[test]
fn an_argument_returned_under_a_count_test_reaches_a_caller_in_another_file() {
    let lib = parse_source_to_cached(
        "package Lib;\nsub slot { if (@_ == 1) { return $_[0] } return 3 }\nsub named { my ($x) = @_; return $x if @_ == 1; return 3 }\n\
         sub shifted { return shift if @_ == 1; return 3 }\n1;\n",
        "Lib",
    );
    for (call, want) in [
        ("slot(Item->new)", "Item"),
        ("named(Item->new)", "Item"),
        ("shifted(Item->new)", "Item"),
        ("slot(Item->new, 1)", "Numeric"),
    ] {
        let src = format!("use Lib;\nmy $x = Lib::{call};\n1;\npackage Item;\nsub new {{ return bless {{}}, shift }}\n1;\n");
        let (t, _) = read_through_rows(&[&lib], &src, "$x", tree_sitter::Point::new(2, 0));
        assert_eq!(t.map(format_type_shape).as_deref(), Some(want), "{call}");
    }
}

/// `reverse` of a list of known length is a list of known length. Laid as
/// "nothing repeated, then n", it had no prefix a reader could count: a
/// `shift` ran past its start, and a loop turning it round panicked.
#[test]
fn a_reversed_list_is_read_and_shifted_like_any_other() {
    let twice = "my @seg = (1, 'a');\nwhile (@seg) { my @rev = reverse @seg; my $last = shift @rev; print $last; @seg = reverse @rev; }\n$seg[0];\n";
    let shifted = "my @l = (1, 2);\nmy $n = 3;\nwhile ($n--) { my @m = @l; @l = reverse @m; shift @l; push @l, 1; }\n$l[0];\n";
    // `@seg` is (1, 'a'), then (1), then (); `@l` is two numbers each round.
    for (src, var, row, want) in [
        (twice, "@seg", 2, "Sequence<>|Sequence<Numeric>|Sequence<Numeric, 'a'>"),
        (shifted, "@l", 3, "Sequence<Numeric, Numeric>"),
    ] {
        let (t, _) = read_through_rows(&[], src, var, tree_sitter::Point::new(row, 0));
        assert_eq!(t.map(format_type_shape).as_deref(), Some(want), "{var}");
    }
    let named = "my ($first, $second) = reverse(1, 'a');\n$first;\n";
    let at = tree_sitter::Point::new(1, 0);
    assert_eq!(read_through_rows(&[], named, "$first", at).0, Some(InferredType::text("a")));
    assert_eq!(read_through_rows(&[], named, "$second", at).0, Some(InferredType::Numeric));
}

/// A test for a text leaves that text of the untyped part of its operand and
/// of a `ref $x` string beside it. The two left as different strings made a
/// value that lost an arm as it grew: "rank did not rise".
#[test]
fn a_string_test_takes_in_the_ref_string_it_reads() {
    let src = "$b1 = ref $c1;\n$b1->{n} = walk($d1);\nfor my $i2 (1..3) {\n if (defined $b1 && $b1 eq 'Foo') { $b1->(); }\n}\n$b1;\n";
    let (t, _) = read_through_rows(&[], src, "$b1", tree_sitter::Point::new(3, 37));
    assert_eq!(t.map(format_type_shape).as_deref(), Some("{ n?: unknown, … }|'Foo'"));
}

/// A class handed up through `ref($p) || $p` and `SUPER::new` is the caller's
/// where parent and child share a file too: while that file's answer is
/// stored the receiver is not known yet, which is not a receiver naming no
/// class.
#[test]
fn a_class_handed_up_within_one_file_is_the_callers() {
    let kid = InferredType::ClassName(ObjectOf::exactly("Kid"));
    for child in [
        "my $p = shift; my $class = ref($p) || $p; return $class->SUPER::new(@_)",
        "my $p = shift; my $class = ref($p); return $class->SUPER::new",
    ] {
        let a = parse_source_to_cached(
            &format!("package Kid;\nour @ISA = ('Base');\nsub new {{ {child} }}\npackage Base;\nsub new {{ my $p = shift; my $class = ref($p) || $p; return bless {{}}, $class }}\n1;\n"),
            "Kid",
        );
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let src = "use Kid;\nmy $q = Kid->new;\n1;\n";
        let fa = crate::build::builder::build(&parser.parse(src, None).unwrap(), src.as_bytes());
        let idx = ModuleIndex::new_for_test();
        idx.register_workspace_module(a.path.to_path_buf(), Arc::clone(&a.analysis));
        for asked in ["first", "again"] {
            let t = fa.inferred_type_via_bag_ctx("$q", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0)), Some(&idx));
            assert_eq!(t.as_ref(), Some(&kid), "{child}, asked {asked}");
        }
    }
}

/// A parent whose files the walk was refused may hold the method, so the
/// next parent in `@ISA` does not answer for it, asked for the method or
/// through `SUPER`.
#[test]
fn a_search_ends_where_the_walk_was_refused() {
    use crate::model::witnesses::ResolutionSession;
    let idx = ModuleIndex::new_for_test();
    for (name, src) in [
        ("Far", "package Far;\nsub far { return {} }\n1;\n"),
        ("Mid", "package Mid;\nuse Far;\nsub s0 { return Far->far }\n1;\n"),
        ("Alt", "package Alt;\nour @ISA = ('Mid', 'Me');\nsub new { return bless {}, shift }\n1;\n"),
    ] {
        let m = parse_source_to_cached(src, name);
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    let src = "package Me;\nsub s0 { return [] }\npackage Own;\nour @ISA = ('Mid', 'Me');\nsub up { my $self = shift; return $self->SUPER::s0 }\npackage main;\nmy $r = Alt->new->s0;\nmy $u = (bless {}, 'Own')->up;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let fa = crate::build::builder::build(&parser.parse(src, None).unwrap(), src.as_bytes());
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let ask = |var, fuel| {
        let _s = ResolutionSession::enter_with_budget(Some(lookup), fuel);
        fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(8, 0)), Some(lookup))
    };
    // Each with the fuel its last consult lacks.
    for (var, short) in [("$r", 3), ("$u", 1)] {
        assert_eq!(ask(var, short), Some(InferredType::Unknown), "{var}: `Mid` was refused, and `Me` does not speak for it");
        let whole = ask(var, short + 1);
        assert!(whole.as_ref().is_some_and(|t| t.is_hash_shaped()), "{var}: the first parent's hash: {whole:?}");
    }
}

/// The first parent in `@ISA` that has the method answers, whichever of the
/// parents the asking file declares, enriched or not.
#[test]
fn a_parent_in_this_file_does_not_answer_ahead_of_one_in_another() {
    let idx = ModuleIndex::new_for_test();
    let m = parse_source_to_cached("package Mid;\nsub s0 { return {} }\n1;\n", "Mid");
    idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let src = "package Me;\nsub s0 { return [] }\npackage Alt;\nour @ISA = ('Mid', 'Me');\npackage main;\nmy $o = bless {}, 'Alt';\nmy $r = $o->s0;\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let mut fa = crate::build::builder::build(&parser.parse(src, None).unwrap(), src.as_bytes());
    let mid_s_hash = |fa: &crate::model::file_analysis::FileAnalysis, when: &str| {
        let t = fa.inferred_type_via_bag_ctx("$r", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(7, 0)), Some(lookup));
        assert!(t.as_ref().is_some_and(|t| t.is_hash_shaped()), "{when}: {t:?}");
    };
    mid_s_hash(&fa, "built");
    fa.enrich_imported_types_with_keys(Some(lookup));
    mid_s_hash(&fa, "enriched");
}

/// An argument that is itself a call counts as many places as the inner call
/// gives, read through the caller's row.
#[test]
fn a_call_passed_to_a_call_counts_the_places_it_gives_with_rows_on() {
    let conf = parse_source_to_cached(
        "package Conf;\nsub one { return $_[1] ? 'x' : 2 }\nsub two { return (3, 'x') }\nsub first { return $_[1] }\nsub second { return $_[2] }\nsub third { return $_[3] }\nsub wrap { my ($s, $v) = @_; return [$v] }\n1;\n",
        "Conf",
    );
    let cases = [
        ("Conf->first(Conf->one(1))", "Numeric|'x'"),
        ("Conf->wrap(Conf->one(1))->[0]", "Numeric|'x'"),
        ("Conf->first(Conf->two)", "Numeric"),
        ("Conf->second(Conf->two)", "'x'"),
        ("Conf->third(Conf->two, 'x')", "'x'"),
        ("Conf->first(3, Conf->nope)", "Numeric"),
        ("Conf->second(3, Conf->nope)", "unknown"),
        ("Conf->third(Conf->nope, 'x', 3)", "Numeric|…"),
    ];
    for (call, want) in cases {
        let loader = parse_source_to_cached(&format!("package Loader;\nuse Conf;\nsub load {{ return {call} }}\n1;\n"), "Loader");
        let (t, _) = read_through_rows(&[&conf, &loader], "use Loader;\nmy $c = Loader->load;\n1;\n", "$c", tree_sitter::Point::new(2, 0));
        assert_eq!(t.map(format_type_shape).as_deref(), Some(want), "{call}");
    }
}

/// What `body`, a method of `Shop::Dom`, answers a reader in another file
/// through `Shop::Dom`'s stored row, where `Shop::Col` lies in a third file.
fn answered_across_files(body: &str) -> String {
    let dom = format!(
        "package Shop::Dom;\nuse Shop::Col;\nsub new {{ my $class = shift; return bless {{}}, $class }}\nsub k {{ 5 }}\n\
         sub made {{ my $s = shift; {body} }}\n1;\n"
    );
    let col = "package Shop::Col;\nsub new { my $class = shift; return bless { a => [@_] }, $class }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    for m in [parse_source_to_cached(&dom, "Shop::Dom"), parse_source_to_cached(col, "Shop::Col")] {
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    let reader = parse_source_to_cached("use Shop::Dom;\nmy $o = Shop::Dom->new;\nmy $r = $o->made();\n$r;\n1;\n", "Reader");
    let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0));
    let got = reader.analysis.inferred_type_via_bag_ctx("$r", at, Some(&idx));
    got.map_or("nothing".into(), |t| crate::model::file_analysis::format_inferred_type(&t))
}

/// A stored row leaves a call into a third file to its reader. Asked with a
/// value that goes round a loop, the loop is solved first and the call asked
/// then: solved along with the loop it would read as anything, never asked.
#[test]
fn a_call_with_a_loops_value_is_asked_of_the_third_file() {
    for body in [
        "return Shop::Col->new(map { $s->k } @_)",
        "return Shop::Col->new(items => [map { $s->k } @_])",
        "my %a = @_; $a{$_} = 1 for qw(a b); return Shop::Col->new($a{a})",
        "my @a = @_; $a[$_] = 1 for 0..$#a; return Shop::Col->new($a[0])",
        "my $n = shift; $n = $n->{next} while $n->{next}; return Shop::Col->new($n)",
    ] {
        assert_eq!(answered_across_files(body), "Shop::Col", "{body}");
    }
}

/// A slot written only while it is empty reads itself, so its value is a loop
/// over what the third file answers, and the reader's to solve.
#[test]
fn a_slot_filled_once_holds_what_the_third_file_makes() {
    for body in [
        "$s->{n} = Shop::Col->new unless $s->{n}; return $s->{n}",
        "return $s->{n} if $s->{n}; my $c = Shop::Col->new; $s->{n} = $c; return $c",
        "our %C; return $C{$_[0]} ||= Shop::Col->new",
    ] {
        assert_eq!(answered_across_files(body), "Shop::Col|…", "{body}");
    }
}

/// `new` returns its class even where it hands the work to a method nothing
/// here types: one written in XS, or in a parent that is not installed. The
/// call says so to a reader in another file, itself or through a sub of the
/// constructor's file.
#[test]
fn a_constructor_that_says_nothing_returns_its_class() {
    for new in [
        "my $class = shift; my $self = $class->_new(@_); return $self",
        "my $class = shift; return $class->_new(@_)",
        "my $class = shift; my $self = $class->_open(@_); return $self",
    ] {
        let kid = format!(
            "package Kid;\nour @ISA = ('Not::Here');\nsub new {{ {new} }}\nsub _open {{ return known(shift)->fresh }}\n\
             sub made {{ my $k = Kid->new; return $k }}\n1;\n"
        );
        let idx = ModuleIndex::new_for_test();
        let kid = parse_source_to_cached(&kid, "Kid");
        idx.register_workspace_module(kid.path.to_path_buf(), Arc::clone(&kid.analysis));
        for call in ["Kid->new", "Kid->made"] {
            let reader = parse_source_to_cached(&format!("use Kid;\nmy $r = {call};\n$r;\n1;\n"), "Reader");
            let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 0));
            let got = reader.analysis.inferred_type_via_bag_ctx("$r", at, Some(&idx));
            let got = got.map(|t| crate::model::file_analysis::format_inferred_type(&t));
            assert_eq!(got.as_deref(), Some("Kid|…"), "{call}, new is {new}");
        }
    }
}

/// A sweep builds a scope for one file on every worker that reads it, and
/// the memos are keyed by the scope's identity: a scope that named itself by
/// its address had each worker resolve the file's receivers again.
#[test]
fn a_scope_is_named_by_the_file_it_serves() {
    use crate::model::file_analysis::CrossFileLookup;
    let idx = ModuleIndex::new_for_test();
    let one = parse_source_to_cached("package One;\n1;\n", "One");
    let two = parse_source_to_cached("package Two;\n1;\n", "Two");
    let scope = |m: &Arc<CachedModule>| crate::index::resolve::origin_scope(&idx, &m.analysis, Some(&m.path));
    let (first, again, other) = (scope(&one), scope(&one), scope(&two));
    assert_eq!(first.identity(), again.identity());
    assert_ne!(first.identity(), other.identity());
}

/// `Base`'s methods as `Kid` inherits them, and `Kid`'s file as an editor
/// holds it, under an index that keeps stored rows: `Kid`'s for `str` says no
/// more than "the method of `Kid`", which is the question being asked.
fn kid_of_base() -> (&'static str, Arc<FileAnalysis>, ModuleIndex) {
    let base = "package Base;\nsub str { return 'x' }\nsub me { my $self = shift; return $self }\n1;\n";
    let kid = "package Kid;\nuse parent 'Base';\nsub own { my $self = shift; $self->str; $self->me }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    for (name, src) in [("Base", base), ("Kid", kid)] {
        idx.register_workspace_module(format!("/w/{name}.pm").into(), parse_source_to_cached(src, name).analysis.clone());
    }
    (kid, parse_source_to_cached(kid, "Kid").analysis.clone(), idx)
}

#[test]
fn a_member_list_shows_what_an_inherited_method_returns() {
    let (_, open, idx) = kid_of_base();
    let row = |method: &str| crate::model::file_analysis::MethodRow { class: "Kid".into(), method: method.into(), from: Some("Base".into()) };
    assert_eq!(open.typed_rows(&[row("str"), row("me")], Some(&idx)), ["Kid (from Base) → 'x'", "Kid (from Base) → Kid"]);
}

/// `me` gives back the object it is called on, a `Kid`. The declaration alone
/// says `Base`, which is what a hover falls back to.
#[test]
fn hover_shows_what_an_inherited_method_returns() {
    let (src, open, idx) = kid_of_base();
    let line = src.lines().nth(2).unwrap();
    for (call, returns) in [("->str", "*returns: 'x'*"), ("->me", "*returns: Kid, its receiver")] {
        let at = tree_sitter::Point::new(2, line.find(call).unwrap() + 2);
        let hover = open.hover_info(at, src, Some(&idx)).unwrap();
        assert!(hover.contains(returns), "{call}: {hover}");
    }
}

/// A plain call of another file's sub hands it its object, though what is
/// passed after it (a call) is not solved yet.
#[test]
fn a_plain_call_into_another_file_passes_its_object_first() {
    let lib = "package Lib;\nsub new { return bless {}, shift }\nsub own { my $self = shift; return $self }\n1;\n";
    let kid = "package Kid;\nuse Lib;\nsub new { return bless {}, shift }\nsub via { my $self = shift; return Lib::own($self, Lib->new) }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module("/w/own/Lib.pm".into(), parse_source_to_cached(lib, "Lib").analysis.clone());
    idx.register_workspace_module("/w/own/Kid.pm".into(), parse_source_to_cached(kid, "Kid").analysis.clone());
    let open = build_fa("package main;\nuse Kid;\nsub top { return Kid->new->via }\n");
    let said = open.sub_return_type_at_arity_ctx("top", crate::model::witnesses::ArgCount::NoCall, Some(&idx));
    assert_eq!(said, Some(InferredType::ClassName(ObjectOf::exactly("Kid"))));
}

/// A closure's `$self` may be of a child class only another file holds, so
/// a method it calls may be the child's.
#[test]
fn a_closure_calls_the_override_of_a_child_in_another_file() {
    let lib = "package Lib;\nsub new { return bless {}, shift }\nsub hook { return 1 }\nsub run { my ($self) = @_; my $f = sub { return $self->hook }; return $f->() }\n1;\n";
    let kid = "package Kid;\nuse parent 'Lib';\nsub hook { return 'x' }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    for (name, src) in [("Lib", lib), ("Kid", kid)] {
        idx.register_workspace_module(format!("/w/run/{name}.pm").into(), parse_source_to_cached(src, name).analysis.clone());
    }
    let open = build_fa("package main;\nuse Kid;\nsub top { return Kid->new->run }\n");
    let said = open.sub_return_type_at_arity_ctx("top", crate::model::witnesses::ArgCount::NoCall, Some(&idx));
    assert_eq!(said.as_ref().map(crate::model::file_analysis::format_type_shape).as_deref(), Some("Numeric|'x'"));
}

/// Another file may add methods to a class (`package Kid;` reopened). The
/// class's own file knows nothing of them, and is asked first.
#[test]
fn a_member_list_shows_what_a_method_added_by_another_file_returns() {
    let (_, open, idx) = kid_of_base();
    let added = "package Kid;\nsub lit { return 'x' }\nsub also { my $self = shift; return $self }\n1;\n";
    idx.register_workspace_module("/w/kid/Added.pm".into(), parse_source_to_cached(added, "Added").analysis.clone());
    let row = |method: &str| crate::model::file_analysis::MethodRow { class: "Kid".into(), method: method.into(), from: None };
    assert_eq!(open.typed_rows(&[row("lit"), row("also")], Some(&idx)), ["Kid → 'x'", "Kid → Kid"]);
}

/// `$app->helper(schema => sub { schema(…) })` declares a method on the
/// controller class; the bare `schema` inside it is still the sub the `use`
/// binds, not the helper, which would make the helper its own answer.
#[test]
fn a_helper_named_as_the_imported_sub_it_calls_returns_what_that_sub_does() {
    let db = parse_source_to_cached(
        "package My::DB;\nuse Exporter 'import';\nour @EXPORT_OK = qw(schema);\nsub schema { return My::Schema->new }\n1;\n",
        "My::DB",
    );
    let app = parse_source_to_cached(
        "package My::App;\nuse Mojo::Base 'Mojolicious', -signatures;\nuse My::DB qw/schema/;\nsub startup ($self) {\n  my $app = $self;\n  $app->helper(schema => sub ($c, $t = '') { return schema($t || 'x') });\n}\n1;\n",
        "My::App",
    );
    let (got, _) = read_through_rows(
        &[&db, &app],
        "package My::C;\nuse Mojo::Base 'Mojolicious::Controller', -signatures;\nsub show ($c) {\n  my $s = $c->schema;\n  $s\n}\n1;\n",
        "$s",
        tree_sitter::Point::new(4, 2),
    );
    assert_eq!(got.and_then(|t| t.class_name().map(|c| c.to_string())).as_deref(), Some("My::Schema"));
}

/// A bare call runs the sub its own package has, so a same-named one of
/// another package in the file answers none of its readers: its value, a call
/// on it, the keys it takes, or the parameters shown while typing it.
#[test]
fn a_bare_call_reads_the_imported_sub_past_another_packages_namesake() {
    let db = parse_source_to_cached(
        "package My::DB;\nuse Exporter 'import';\nour @EXPORT_OK = qw(schema);\nsub schema { my ($real) = @_; return My::Schema->new }\n1;\n",
        "My::DB",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(db.path.to_path_buf(), Arc::clone(&db.analysis));
    let src = "package Other;\nsub schema { my ($wrong) = @_; return Other->new }\npackage main;\nuse My::DB qw/schema/;\nmy $s = schema(1);\n$s;\n";
    let fa = parse_source_to_cached(src, "main").analysis.clone();
    let class = |t: Option<InferredType>| t.and_then(|t| t.class_name().map(|c| c.to_string()));
    let (at, end) = (tree_sitter::Point::new(4, 8), tree_sitter::Point::new(5, 2));

    assert_eq!(class(fa.inferred_type_via_bag_ctx("$s", crate::model::witnesses::ReadPoint::position(end), Some(&idx))).as_deref(), Some("My::Schema"));
    assert_eq!(class(fa.written_receiver_type(&crate::model::file_analysis::WrittenReceiver::name("schema", end), Some(&idx))).as_deref(), Some("My::Schema"));
    let callee = fa.callee_at(at, Some(&idx)).expect("the call names a sub");
    assert_eq!(callee.input, crate::model::file_analysis::HashKeyOwner::named_input(Some("My::DB".into()), "schema"));
    let shown = fa.signatures_for_call("schema", false, None, at, Some(&idx));
    assert_eq!(shown[0].params[0].name, "$real");
}

/// `return () unless $d; return other($d)`, where nothing types `other`: read
/// from another file the list may still hold anything, not only be empty.
#[test]
fn a_return_nothing_types_opens_the_list_another_file_reads() {
    let l = parse_source_to_cached("package L;\nsub items { my ($d) = @_; return () unless $d; return other($d) }\n1;\n", "L");
    let (item, _) = read_through_rows(&[&l], "use L;\nmy @m = L::items(1);\nmy $x = $m[0];\n1;\n", "$x", tree_sitter::Point::new(3, 0));
    assert_eq!(item, Some(InferredType::Unknown));
    let (list, _) = read_through_rows(&[&l], "use L;\nmy @m = L::items(1);\n1;\n", "@m", tree_sitter::Point::new(2, 0));
    assert_eq!(list.map(|t| crate::model::file_analysis::format_inferred_type(&t)).as_deref(), Some("Sequence<unknown…>"));
}

/// Two classes that inherit from each other, neither defining the method
/// called: nothing answers the call, so its result may be anything. A walk
/// that took its own round for a value would say it never comes back.
#[test]
fn a_method_no_class_of_an_inheritance_loop_defines_has_an_unknown_result() {
    let a = parse_source_to_cached("package A;\nuse parent -norequire, 'B';\nsub new { return bless {}, shift }\n1;\n", "A");
    let b = parse_source_to_cached("package B;\nuse parent -norequire, 'A';\n1;\n", "B");
    let src = "use A;\nmy $q = A->new;\nmy $r = $q->nosuch(1);\n$r;\n";
    let (object, _) = read_through_rows(&[&a, &b], src, "$q", tree_sitter::Point::new(3, 0));
    assert_eq!(object.and_then(|t| t.class_name().map(|c| c.to_string())).as_deref(), Some("A"));
    let (result, _) = read_through_rows(&[&a, &b], src, "$r", tree_sitter::Point::new(3, 0));
    assert_eq!(result, None);
}

/// `$r` after `call`, read in a file whose own subs all make a `Kid`, where
/// `Lib` has `body` and subs of its own that all make a `Kid`: a sub looked
/// up by its number in the wrong file is one of those. Asked through stored
/// rows, then of `Lib`'s own facts.
fn class_across_files(body: &str, call: &str) -> [Option<String>; 2] {
    let kids = |p: char| (0..12).map(|i| format!("sub {p}{i} {{ return Kid->new }} ")).collect::<String>();
    let maker = |class: &str| parse_source_to_cached(&format!("package {class};\nsub new {{ return bless {{}}, shift }}\n1;\n"), class);
    let lib = format!("package Lib;\nuse Exporter 'import';\nour @EXPORT_OK = qw(f);\n{}\nsub f {{ {body} }}\n{}\n1;\n", kids('a'), kids('b'));
    let deps = [parse_source_to_cached(&lib, "Lib"), maker("Kid"), maker("Folk")];
    let src = format!("use Lib qw(f);\n{}\nmy $r = {call};\n{}\n1;\n", kids('c'), kids('d'));
    [ModuleIndex::new_for_test(), ModuleIndex::new_for_test()].map(|idx| {
        for m in &deps {
            idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
        }
        let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0));
        let got = build_fa(&src).inferred_type_via_bag_ctx("$r", at, Some(&idx));
        got.and_then(|t| t.class_name().map(str::to_string))
    })
}

/// A sub another file returns is not the reader's sub of the same number.
#[test]
fn a_returned_sub_runs_where_it_was_written() {
    let folk = || Some("Folk".to_string());
    for (body, call) in [
        ("return sub { return Folk->new }", "f()->()"),
        ("return { mk => sub { return Folk->new } }", "f()->{mk}->()"),
    ] {
        assert_eq!(class_across_files(body, call), [folk(), folk()], "{call}");
    }
}

/// So does a sub handed to another file.
#[test]
fn a_passed_sub_runs_where_it_was_written() {
    let folk = || Some("Folk".to_string());
    for body in ["my ($cb) = @_; return $cb->()", "return &{$_[0]}()"] {
        assert_eq!(class_across_files(body, "f(sub { return Folk->new })"), [folk(), folk()], "{body}");
    }
}

/// A sub that comes back from another file is still the reader's own.
#[test]
fn a_sub_handed_back_is_still_the_readers() {
    let folk = || Some("Folk".to_string());
    for (body, call) in [
        ("my ($cb) = @_; return $cb", "f(sub { return Folk->new })->()"),
        ("my ($cb) = @_; return { cb => $cb }", "f(sub { return Folk->new })->{cb}->()"),
    ] {
        assert_eq!(class_across_files(body, call), [folk(), folk()], "{call}");
    }
}

/// The type of `var` at `at` in `src`, where the other
/// files are `deps`, with no stored rows between them.
fn type_beside(deps: &[(&str, &str)], src: &str, var: &str, at: tree_sitter::Point) -> Option<InferredType> {
    let idx = ModuleIndex::new_for_test();
    for (name, text) in deps {
        let m = parse_source_to_cached(text, name);
        idx.register_workspace_module(m.path.to_path_buf(), Arc::clone(&m.analysis));
    }
    build_fa(src).inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(at), Some(&idx))
}

/// The string another file's `ref` gave says nothing of the variable this
/// file asked at the same row and columns.
#[test]
fn a_ref_string_of_another_file_does_not_guard_this_files_variable() {
    let src = "use Lib;\nsub f { my ($y) = @_;\nmy $o = ref $y;\nmy $t = Lib::tag(1);\nif ($t eq 'HASH') {\n$y; } }\n1;\n";
    let lib = "package Lib;\nsub tag { my ($x) = @_;\nreturn  ref $x; }\n1;\n";
    assert_eq!(type_beside(&[("Lib", lib)], src, "$y", tree_sitter::Point::new(5, 0)), Some(InferredType::Unknown));
    // The file's own string does guard it.
    let own = src.replace("Lib::tag(1)", "$o");
    assert_eq!(type_beside(&[("Lib", lib)], &own, "$y", tree_sitter::Point::new(5, 0)), Some(InferredType::HashRef));
}

/// Nor does it build an object of whatever this file holds where the other
/// file's operand stood.
#[test]
fn a_ref_string_of_another_file_does_not_name_this_files_class() {
    let folk = "package Folk;\nsub new { return bless {}, shift }\n1;\n";
    let lib = "package Lib;\nuse Folk;\nsub f { my ($c) = @_; return bless {}, $c }\nsub g { my $k = Folk->new; $k }\n1;\n";
    let src = "use Lib;\nmy $x = shift;\n\n               my $t = ref $x;\nmy $r = Lib::f($t);\n1;\n";
    assert_eq!(type_beside(&[("Folk", folk), ("Lib", lib)], src, "$r", tree_sitter::Point::new(5, 0)), Some(InferredType::Unknown));
}

/// What `vars` hold at the end of `caller`, over the project's `files`: read
/// off stored rows, and off the files themselves.
fn classes_of_vars<const N: usize>(files: &[(&str, &str)], caller: &str, vars: [&str; N], rows: bool) -> [Option<String>; N] {
    let kept: Arc<std::sync::Mutex<InMemory>> = Default::default();
    let idx = if rows { ModuleIndex::keeping_rows_for_test(kept) } else { ModuleIndex::new_for_test() };
    for (name, source) in files {
        let file = parse_source_to_cached(source, name);
        idx.register_workspace_module(file.path.to_path_buf(), Arc::clone(&file.analysis));
    }
    let tree = crate::build::builder::create_parser().parse(caller, None).unwrap();
    let fa = crate::build::builder::build(&tree, caller.as_bytes());
    let end = crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(caller.matches('\n').count(), 0));
    vars.map(|var| fa.inferred_type_via_bag_ctx(var, end, Some(&idx)).and_then(|t| t.class_name().map(str::to_string)))
}

/// A sub another file writes into a class (`sub Kid::make`, `*Kid::made`)
/// is the class's own: a call answers what it returns, and it hides the
/// parent's of that name.
#[test]
fn a_method_another_file_writes_into_a_class_answers_its_calls() {
    let files = [
        ("Folk", "package Folk;\nsub new { return bless {}, shift }\nsub make { return Folk->new }\n1;\n"),
        ("Kid", "package Kid;\nuse parent 'Folk';\n1;\n"),
        ("Toy", "package Toy;\nsub new { return bless {}, shift }\n1;\n"),
        ("Extras", "package Extras;\nuse Toy;\nsub Kid::make { return Toy->new }\n*Kid::made = sub { return Toy->new };\n1;\n"),
    ];
    let caller = "use Kid;\nuse Extras;\nmy $made = Kid->new->made;\nmy $make = Kid->new->make;\nmy $folk = Folk->new->make;\n";
    for rows in [false, true] {
        let held = classes_of_vars(&files, caller, ["$made", "$make", "$folk"], rows);
        assert_eq!(held.each_ref().map(Option::as_deref), [Some("Toy"), Some("Toy"), Some("Folk")], "rows {rows}");
    }
}

/// An object made in another file keeps what it holds through a chain of
/// calls there: `Art->cds` is a box of CDs, so `first` on it is a CD, and
/// `arts` of that is a box of Arts.
#[test]
fn a_chain_in_another_file_keeps_what_its_objects_hold() {
    let files = [
        (
            "Box",
            "package Box;\nsub of { my ($class, $row) = @_; return bless { row => $row }, $class }\n\
             sub first { my $self = shift; return $self->{row} }\nsub same { return $_[0] }\n\
             sub twice { my $self = shift; return $self->same->first }\n\
             sub deep { my $self = shift; return $self->first->cds->first }\n1;\n",
        ),
        (
            "Art",
            "package Art;\nuse Box;\nuse CD;\nsub new { return bless {}, shift }\nsub cds { return Box->of(CD->new) }\n\
             sub one { return $_[0]->cds->first }\nsub back { return $_[0]->cds->first->artist }\n1;\n",
        ),
        (
            "CD",
            "package CD;\nuse Box;\nuse Art;\nsub new { return bless {}, shift }\nsub artist { return Art->new }\n\
             sub arts { return Box->of(Art->new) }\n1;\n",
        ),
    ];
    let caller = "use Box;\nuse Art;\nuse CD;\nmy $box = Box->of(Art->new);\nmy $twice = $box->twice;\nmy $deep = $box->deep;\n\
                  my $on = $box->deep->arts->first;\nmy $one = Art->new->one;\nmy $back = Art->new->back;\n";
    for rows in [false, true] {
        let held = classes_of_vars(&files, caller, ["$twice", "$deep", "$on", "$one", "$back"], rows);
        assert_eq!(held.each_ref().map(Option::as_deref), [Some("Art"), Some("CD"), Some("Art"), Some("CD"), Some("Art")], "rows {rows}");
    }
}

/// A stored row of a script speaks of the script's own `main`: the helper it
/// declares, one a file it runs with declares, and one a `use` brings it.
#[test]
fn a_scripts_row_reads_its_own_main() {
    use crate::model::file_analysis::{Span, Top};
    use crate::util::canonical_path::CanonicalPath;
    let idx = ModuleIndex::new_for_test();
    let hold = |name: &str, src: &str| {
        let path = CanonicalPath::fixture(std::path::PathBuf::from(format!("/p/{name}")));
        let mut fa = (*parse_source_to_cached(src, name).analysis).clone();
        fa.set_origin(Some(path.as_path()));
        idx.register_workspace_resident(path.to_path_buf(), std::sync::Arc::new(fa));
        path
    };
    hold("Bug.pm", "package Bug;\nsub new { return bless {}, shift }\n1;\n");
    hold("Task.pm", "package Task;\nsub new { return bless {}, shift }\n1;\n");
    hold("Make.pm", "package Make;\nuse parent 'Exporter';\nour @EXPORT = ('make');\nsub make { return Task->new }\n1;\n");
    hold("Kit.pm", "package Kit;\nsub new { return bless {}, shift }\n1;\n");
    hold("lib.pl", "sub make { return Kit->new }\n1;\n");
    // Each asks for the value of its last line's `make()`.
    let class = |name: &str, src: &str| {
        let path = hold(name, src);
        let row = src.lines().count() - 1;
        let at = Span { start: tree_sitter::Point::new(row, 0), end: tree_sitter::Point::new(row, "make()".len()) };
        let held = idx.cached_by_path(&path).unwrap();
        Top::written_in(&held, at, &idx).and_then(|t| t.exact_class().map(str::to_string))
    };
    assert_eq!(class("a.pl", "sub make { return Bug->new }\nmake();\n").as_deref(), Some("Bug"));
    assert_eq!(class("c.pl", "do './lib.pl';\nmake();\n").as_deref(), Some("Kit"));
    assert_eq!(class("d.pl", "use Make;\nmake();\n").as_deref(), Some("Task"));
}
