//! The words at a place that takes a class (`class_names()`) are references to
//! one, and the parents of the package where the place says it inherits.

use super::*;

const SHOP: &str = r#"
    fn id() { "shop" }
    fn api() { 2 }
    fn language() { "perl" }
    fn triggers() { [] }
    fn framework_mode_makers() { [ #{ "module": "Shop::OO", flavor: "Moo", imports: ["has", "with", "extends"] } ] }
    fn sub_row(name, place, inherits) {
        #{ at: #{ "call": #{ target: #{ Sub: #{ "package": "Shop::Load", name: name } }, place: place } }, inherits: inherits }
    }
    fn class_names() {
        // The first is said twice, as by two plugins, and counts once.
        [ sub_row("load_class", #{ from_start: 0 }, "no"),
          sub_row("load_class", #{ from_start: 0 }, "no"),
          sub_row("load_last", #{ from_end: 0 }, "no"),
          sub_row("load_all", #{ any: true }, "no"),
          sub_row("mixin", #{ from_start: 1 }, "adds") ]
    }
"#;

fn built(source: &str) -> FileAnalysis {
    use crate::build::plugin::rhai_host::{make_engine, RhaiPlugin};
    let engine = std::sync::Arc::new(make_engine());
    let mut registry = crate::build::plugin::PluginRegistry::new();
    for plugin in [include_str!("../../../../frameworks/moo.rhai"), SHOP] {
        registry.register(Box::new(RhaiPlugin::from_source(plugin, engine.clone()).expect("the plugin loads")));
    }
    build_with_plugins(&parse(source), source.as_bytes(), std::sync::Arc::new(registry))
}

/// The classes the last line of `source` names, in the order written.
fn named(source: &str) -> Vec<String> {
    let last = source.lines().count() - 1;
    let fa = built(source);
    let mut refs: Vec<_> = fa.refs().every().filter(|r| r.kind == RefKind::PackageRef && r.span.start.row == last).collect();
    refs.sort_by_key(|r| r.span.start);
    refs.into_iter().map(|r| r.target_name.clone()).collect()
}

fn parents(source: &str, package: &str) -> Vec<String> {
    built(source).declared_parents(package).to_vec()
}

#[test]
fn a_call_names_a_class_where_its_row_says() {
    for (call, classes) in [
        ("load_class('Shop::Row');", &["Shop::Row"][..]),
        ("load_class \"Shop::Row\";", &["Shop::Row"]),
        ("load_class(Row);", &["Row"]),
        ("load_class('Shop::Row', 'Shop::Cart');", &["Shop::Row"]),
        ("load_class(qw(Shop::Row Shop::Cart));", &["Shop::Row"]),
        ("load_last(1, 'Shop::Row', 'Shop::Cart');", &["Shop::Cart"]),
        ("load_last(@more, qw(Shop::Row Shop::Cart));", &["Shop::Cart"]),
        ("load_all('Shop::Row', qw(Shop::Cart Shop::Till));", &["Shop::Row", "Shop::Cart", "Shop::Till"]),
        // What is no word written there.
        ("load_class($class);", &[]),
        ("load_class(\"Shop::$name\");", &[]),
        ("load_class({ class => 'Shop::Row' });", &[]),
        ("load_all({ class => 'Shop::Row' }, ['Shop::Cart']);", &[]),
        ("load_class('not a class');", &[]),
        ("load_other('Shop::Row');", &[]),
        ("$loader->load_class('Shop::Row');", &[]),
    ] {
        assert_eq!(named(&format!("use Shop::Load;\n{call}")), classes, "{call}");
    }
}

/// The row is of one package's sub, whichever `use` brings it in and under
/// whatever name.
#[test]
fn a_call_is_of_the_sub_the_file_binds() {
    for (before, call, classes) in [
        ("use Shop::Load 'load_class';", "load_class('Shop::Row');", &["Shop::Row"][..]),
        ("use Shop::Load load_class => { -as => 'load' };", "load('Shop::Row');", &["Shop::Row"]),
        ("", "Shop::Load::load_class('Shop::Row');", &["Shop::Load", "Shop::Row"]),
        ("use Shop::Other 'load_class';", "load_class('Shop::Row');", &[]),
        ("use Shop::Load ();", "load_class('Shop::Row');", &[]),
        ("use Shop::Load; sub load_class { }", "load_class('Shop::Row');", &[]),
    ] {
        assert_eq!(named(&format!("{before}\n{call}")), classes, "{before} {call}");
    }
}

#[test]
fn a_row_that_inherits_gives_the_package_its_parents() {
    for (code, want) in [
        ("use Shop::Load; mixin(Shop => 'Shop::Row', 'Shop::Cart');", &["Shop::Row"][..]),
        ("use Shop::Load; load_class('Shop::Row');", &[]),
        // Moo's rows hold of each module that brings its keywords.
        ("use Shop::OO; extends 'Shop::Row'; with qw(Shop::Priced Shop::Named);", &["Shop::Row", "Shop::Priced", "Shop::Named"]),
        ("use Role::Tiny::With; with 'Shop::Priced';", &["Shop::Priced"]),
        ("with 'Shop::Priced';", &[]),
    ] {
        assert_eq!(parents(&format!("package Shop;\n{code}\n1;\n"), "Shop"), want, "{code}");
    }
}

/// A class `use Mojo::Base` names is a parent as `use parent`'s is, ahead of
/// the base class a flag adds. A flag is no class.
#[test]
fn mojo_base_names_a_parent() {
    for (line, want) in [
        ("use Mojo::Base 'Shop::Controller', -signatures;", &["Shop::Controller"][..]),
        ("use Mojo::Base -base, -signatures;", &["Mojo::Base"]),
        ("use Mojo::Base -strict;", &[]),
        ("use Mojo::EventEmitter -base;", &["Mojo::EventEmitter"]),
    ] {
        let fa = build_fa(&format!("package Shop;\n{line}\n1;\n"));
        assert_eq!(fa.declared_parents("Shop"), want, "{line}");
    }
    let fa = build_fa("package Shop;\nuse Mojo::Base 'Shop::Controller', -signatures;\n1;\n");
    let kinds: Vec<&RefKind> = fa.refs().every().filter(|r| r.target_name == "Shop::Controller").map(|r| &r.kind).collect();
    assert_eq!(kinds, [&RefKind::PackageRef], "a class, and no sub it brings in");
}

/// Type::Utils' `extends` names the libraries whose types it copies: classes,
/// and no parents.
#[test]
fn a_type_library_names_the_libraries_it_extends() {
    let fa = build_fa("package My::Types;\nuse Type::Library -base;\nuse Type::Utils -all;\nextends 'Types::Standard', 'Shop::Types';\n1;\n");
    let mut classes: Vec<_> = fa.refs().every().filter(|r| r.kind == RefKind::PackageRef && r.span.start.row == 3).collect();
    classes.sort_by_key(|r| r.span.start);
    assert_eq!(classes.iter().map(|r| &*r.target_name).collect::<Vec<_>>(), ["Types::Standard", "Shop::Types"]);
    assert_eq!(fa.declared_parents("My::Types"), ["Type::Library"]);
}

/// Jojo::Base's `-base` hands out a `with`.
#[test]
fn jojo_base_composes_roles() {
    let fa = build_fa("package Shop;\nuse Jojo::Base -base;\nwith 'Shop::Priced';\n1;\n");
    assert_eq!(fa.declared_parents("Shop"), ["Jojo::Base", "Shop::Priced"]);
}

/// `extends` assigns `@ISA`, so the parents the package had are gone, the
/// framework's own base with them. A role is composed, and stays.
#[test]
fn a_row_says_whether_its_classes_replace_the_parents() {
    for (code, want) in [
        ("use parent 'Core'; use Moose; with 'Priced'; extends 'Jobs';", &["Jobs", "Priced"][..]),
        ("use Moose; extends 'Core'; extends 'Jobs'; with 'Priced';", &["Jobs", "Priced"]),
        ("use Moose; with 'Priced'; with 'Named';", &["Priced", "Named", "Moose::Object"]),
        // Its parent is not known, and is not Moose::Object.
        ("use Moose; extends $base;", &[]),
        ("use Shop::Load; use parent 'Core'; mixin(1, 'Jobs');", &["Core", "Jobs"]),
    ] {
        assert_eq!(parents(&format!("package Shop;\n{code}\n1;\n"), "Shop"), want, "{code}");
    }
}
