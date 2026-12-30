//! A rail (`rails()`): a place that is no class, which the classes a plugin
//! lists look in after their own ancestors.

use super::*;
use crate::model::file_analysis::HandlerOwner;

/// `$hub->put('x')` puts a method `x`, and a handler `x` that `fire`
/// dispatches to, on the rail `hub`, which `Shop` and `Bank` reach.
const HUB: &str = r#"
fn id() { "hub" }
fn api() { 2 }
fn language() { "perl" }
fn triggers() { [ #{ Always: () } ] }
fn rails() { [ #{ name: "hub", reached_from: ["Shop", "Bank"] } ] }
fn dispatch_verbs() {
    [ #{ slot: #{ target: #{ Method: #{ class: "Shop", name: "fire" } }, place: #{ from_start: 0 } }, owner: #{ Rail: "hub" } } ]
}
fn patterns() {
    [ #{ name: "put",
         query: `(method_call_expression method: (method) @verb arguments: (_) @args (#eq? @verb "put"))`,
         bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 } } },
         projections: #{ name: ["str"] } } ]
}
fn on_match(pattern, m) {
    let name = m.captures.name.str;
    let at = m.captures.name.span;
    [
        #{ Method: #{ name: name, owner: #{ Rail: "hub" }, span: at, selection_span: at, params: [], is_method: true,
                      return_type: "'text'", doc: (), display: () } },
        #{ Handler: #{ name: name, owner: #{ Rail: "hub" }, dispatchers: ["fire"], params: [], span: at, selection_span: at } },
    ]
}
"#;

fn with_hub(src: &str) -> FileAnalysis {
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(HUB, engine).expect("plugin loads");
    let mut reg = crate::build::plugin::PluginRegistry::new();
    reg.register(Box::new(plugin));
    let tree = create_parser().parse(src, None).unwrap();
    build_with_plugins(&tree, src.as_bytes(), std::sync::Arc::new(reg))
}

const SRC: &str = "package Shop; sub new { bless {}, shift }
package Kiosk; our @ISA = ('Shop');
package Bank; sub own { 1 }
package Farm; sub new { bless {}, shift }
package main;
my $k = Kiosk->new;
$k->put('own');
my $got = $k->own;
$k->fire('own');
";

#[test]
fn every_class_that_reaches_the_rail_finds_what_is_on_it() {
    let fa = with_hub(SRC);
    let on = |class: &str| fa.resolve_method_in_ancestors(class, "own", None).map(|r| r.class().to_string());
    assert_eq!(on("Shop").as_deref(), Some("hub rail"));
    assert_eq!(on("Kiosk").as_deref(), Some("hub rail"), "a subclass looks where its parent does");
    assert_eq!(on("Bank").as_deref(), Some("Bank"), "its own method comes first");
    assert_eq!(on("Farm"), None, "nobody listed it");
    assert_eq!(fa.inferred_type_via_bag("$got", Point::new(8, 0)), Some(InferredType::text("text")));
}

#[test]
fn a_verb_dispatches_into_a_rail() {
    let fa = with_hub(SRC);
    let fired: Vec<_> = fa.applicable_dispatches(None).into_iter().map(|d| (d.name, d.owner)).collect();
    assert_eq!(fired, [("own".to_string(), HandlerOwner::Rail("hub".into()))]);

    let mut listed = Vec::new();
    fa.for_each_dispatch_handler_on_class("Kiosk", &["fire"], None, |h| listed.push(h.sym.name.clone()));
    assert_eq!(listed, ["own"], "completion lists the rail's handlers from a class that reaches it");
}

/// A plugin's method on the rail is there whether or not the program loads
/// the file it is written in, so no file is named as one to load for it.
#[test]
fn a_method_on_a_rail_is_no_files_to_load() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let provider = with_hub("package Rows::Artist;\nmain->put('artists');\n1;\n");
    idx.register_workspace_module(std::path::PathBuf::from("/fake/Rows/Artist.pm"), std::sync::Arc::new(provider));
    let fa = with_hub("package Shop;\nsub new { bless {}, shift }\n1;\n");
    let found = fa.resolve_method_in_ancestors("Shop", "artists", Some(&idx));
    assert!(
        matches!(&found, Some(crate::model::file_analysis::MethodResolution::CrossFile { class, at: Some(at), .. }) if class == "hub rail" && at.module.path.ends_with("Rows/Artist.pm")),
        "{found:?}"
    );
    assert_eq!(fa.bridged_helper_provider("Shop", "artists", Some(&idx)), None);
}
