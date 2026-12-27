//! Callables a call runs before it returns (`CallbackContract::runs`): what
//! their bodies write holds past the call, as the contract says how often
//! and whether a death in them ends there.

use super::*;
use crate::build::builder::build_with_prototypes;
use crate::model::file_analysis::{format_type_shape, PrototypeRow};

fn at(fa: &FileAnalysis, var: &str, row: usize) -> String {
    fa.inferred_type_via_bag(var, Point::new(row, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

/// `src` built with the prototypes Test2::V0's own source gives its tools.
fn with_v0(src: &str) -> FileAnalysis {
    let row = |name: &str| PrototypeRow { package: "main".into(), name: name.into(), prototype: "&".into() };
    let tree = create_parser().parse(src, None).unwrap();
    build_with_prototypes(&tree, src.as_bytes(), &[row("lives"), row("warns")])
}

/// `src` built with only a plugin stating `Kit::run`'s contract.
fn with_kit(runs: &str, catches: bool, src: &str) -> FileAnalysis {
    let plugin_src = format!(
        r#"
        fn id() {{ "kit" }}
        fn api() {{ 2 }}
        fn language() {{ "perl" }}
        fn triggers() {{ [] }}
        fn callback_contracts() {{
            [ #{{ slot: #{{ target: #{{ Sub: #{{ "package": "Kit", name: "run" }} }}, place: #{{ from_start: 0 }} }},
                 passes: [], when: (), runs: "{runs}", catches: {catches} }} ]
        }}
    "#
    );
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(&plugin_src, engine).expect("plugin compiles");
    let mut reg = crate::build::plugin::PluginRegistry::new();
    reg.register(Box::new(plugin));
    let mut parser = create_parser();
    let tree = parser.parse(src, None).unwrap();
    build_with_plugins(&tree, src.as_bytes(), std::sync::Arc::new(reg))
}

const KIT: &str = "package Kit;\nsub run { $_[0]->() }\npackage main;\n";

#[test]
fn a_body_that_runs_once_leaves_its_write() {
    let fa = with_v0("use Test2::V0;\nmy $w = 1; warns { $w = 'x' };\nmy $done = 1;\n");
    assert_eq!(at(&fa, "$w", 2), "String");
    // Spelled as a sub, in parentheses, it reads the same.
    let fa = with_v0("use Test2::V0;\nmy $w = 1; warns(sub { $w = 'x' });\nmy $done = 1;\n");
    assert_eq!(at(&fa, "$w", 2), "String");
}

#[test]
fn a_return_in_the_body_comes_out_past_the_call() {
    let fa = with_v0("use Test2::V0;\nmy $t = shift;\nmy $w = 1; warns { if ($t) { return } $w = 'x' };\nmy $done = 1;\n");
    assert_eq!(at(&fa, "$w", 3), "Numeric|String");
    // Braces whose first statement is a `return` hold statements too.
    let fa = with_v0("use Test2::V0;\nmy $w = 1; warns { return; $w = 'x' };\nmy $done = 1;\n");
    assert_ne!(at(&fa, "$w", 2), "String");
}

#[test]
fn a_body_that_catches_reads_as_an_eval() {
    let body = "{ $k = 'x'; die 'y'; $k = [] }";
    let eval = build_fa(&format!("my $k = 1; eval {body};\nmy $done = 1;\n"));
    let lives = with_v0(&format!("use Test2::V0;\nmy $k = 1; lives {body};\nmy $done = 1;\n"));
    assert_eq!(at(&eval, "$k", 1), "Numeric|String");
    assert_eq!(at(&lives, "$k", 2), "Numeric|String");
    // One that does not catch never comes back past the death.
    let warns = with_v0(&format!("use Test2::V0;\nmy $k = 1; warns {body};\nmy $done = 1;\n"));
    assert_eq!(at(&warns, "$k", 2), "-");
}

#[test]
fn a_body_that_may_run_may_leave_the_value_before_it() {
    let fa = with_kit("maybe", false, &format!("{KIT}my $m = 1; Kit::run(sub {{ $m = 'x' }});\nmy $done = 1;\n"));
    assert_eq!(at(&fa, "$m", 4), "Numeric|String");
}

#[test]
fn a_body_that_runs_many_times_reads_its_own_writes() {
    let src = |runs| with_kit(runs, false, &format!("{KIT}my $m = 1; Kit::run(sub {{ my $p = $m; $m = 'x'; }});\nmy $done = 1;\n"));
    let p_at = |fa: &FileAnalysis| fa.inferred_type_via_bag("$p", Point::new(3, 38)).as_ref().map_or_else(|| "-".into(), format_type_shape);
    assert_eq!(p_at(&src("many")), "Numeric|String");
    assert_eq!(p_at(&src("once")), "Numeric");
    assert_eq!(at(&src("many"), "$m", 4), "Numeric|String");
}

#[test]
fn a_body_that_runs_later_is_no_runs_now_body() {
    // A stored callback may run at any later call: past it the variable
    // may still hold what it held.
    let fa = with_kit("later", false, &format!("{KIT}my $m = 1; Kit::run(sub {{ $m = 'x' }});\nmy $done = 1;\n"));
    assert_ne!(at(&fa, "$m", 4), "String");
}
