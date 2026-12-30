//! Tests for the query-declared plugin capture
//! (`src/builder/pattern_dispatch.rs`, design in
//! `docs/adr/plugin-system.md`). A child of the `tests` module so
//! it shares `build_fa` and the bundled registry.

use super::*;
use crate::build::plugin::{
    EmitAction, FrameworkPlugin, MatchContext, PatternSpec, PluginRegistry, Trigger,
};
use std::sync::Arc;

/// Every bundled plugin pattern's `expect` snippets must hold against
/// the real grammar. This is the ring-2 verification story from the
/// design doc, live: a pattern edit that silently stops matching (the
/// field-queryability trap) fails HERE, not in production.
#[test]
fn bundled_pattern_expects_hold() {
    let reg = crate::build::plugin::plugin_registry(crate::model::conventions::PERL_LANGUAGE);
    let mut checked = 0usize;
    for p in reg.all() {
        for spec in p.patterns() {
            assert!(
                !spec.expect.is_empty(),
                "plugin `{}` pattern `{}` has no expect snippets — every \
                 pattern must ship self-verification",
                p.id(),
                spec.name
            );
            crate::build::builder::pattern_dispatch::verify_pattern_expects(spec)
                .unwrap_or_else(|e| panic!("plugin `{}`: {}", p.id(), e));
            checked += 1;
        }
    }
    assert!(
        checked >= 1,
        "at least mojo-events declares patterns; the loop must have run"
    );
}

// ---- Fixed-point gating ----
//
// A pattern emission can change trigger inputs (PackageParent →
// ClassIsa). The dispatch loop must re-evaluate gates and dispatch
// newly-applicable plugins' matches in a later round.

/// Always-on plugin whose pattern emission makes the enclosing package
/// isa `Widget::Base`.
struct BridgePlugin {
    triggers: Vec<Trigger>,
    patterns: Vec<PatternSpec>,
}

impl BridgePlugin {
    fn new() -> Self {
        Self {
            triggers: vec![Trigger::Always],
            patterns: vec![PatternSpec {
                triggers: None,
                name: "make".into(),
                query: r#"
                    (method_call_expression
                      method: (_) @verb (#eq? @verb "make_widget")
                    ) @call
                "#
                .into(),
                projections: Default::default(),
                receiver: None,
            bind_args: None,
                expect: vec![],
            }],
        }
    }
}

impl FrameworkPlugin for BridgePlugin {
    fn id(&self) -> &str {
        "test-bridge"
    }
    fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }
    fn patterns(&self) -> &[PatternSpec] {
        &self.patterns
    }
    fn on_match(&self, _pattern: &str, m: &MatchContext) -> Vec<EmitAction> {
        vec![EmitAction::PackageParent {
            package: m.package.clone().unwrap_or_default(),
            parent: "Widget::Base".into(),
        }]
    }
}

/// Gated plugin: fires only for packages isa `Widget::Base` — which
/// only becomes true through BridgePlugin's round-1 emission.
struct WidgetPlugin {
    triggers: Vec<Trigger>,
    patterns: Vec<PatternSpec>,
}

impl WidgetPlugin {
    fn new() -> Self {
        Self {
            triggers: vec![Trigger::ClassIsa("Widget::Base".into())],
            patterns: vec![PatternSpec {
                triggers: None,
                name: "finish".into(),
                query: r#"
                    (method_call_expression
                      method: (_) @verb (#eq? @verb "finish_widget")
                    ) @call
                "#
                .into(),
                projections: Default::default(),
                receiver: None,
            bind_args: None,
                expect: vec![],
            }],
        }
    }
}

impl FrameworkPlugin for WidgetPlugin {
    fn id(&self) -> &str {
        "test-widget"
    }
    fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }
    fn patterns(&self) -> &[PatternSpec] {
        &self.patterns
    }
    fn on_match(&self, _pattern: &str, m: &MatchContext) -> Vec<EmitAction> {
        vec![EmitAction::Method {
            name: "made".into(),
            span: m.span,
            selection_span: m.span,
            params: vec![],
            is_method: true,
            return_type: None,
            doc: None,
            owner: None,
            display: None,
            hide_in_outline: false,
            opaque_return: false,
            outline_label: None,
            verb: None,
            returns_value: None,
            attr: None,
            callable: None,
        }]
    }
}

#[test]
fn pattern_dispatch_reaches_fixed_point_over_gating() {
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(BridgePlugin::new()));
    reg.register(Box::new(WidgetPlugin::new()));
    let source = "package P;\n$w->make_widget;\n$w->finish_widget;\n";
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, source.as_bytes(), Arc::new(reg));

    // Round 1: bridge (Always) fires, minting the parent edge.
    assert!(
        fa.declared_parents("P").iter().any(|p| p == "Widget::Base"),
        "bridge plugin's PackageParent emission must land; got {:?}",
        fa.packages
    );
    // Round 2: widget's ClassIsa gate is now true, so its match — same
    // tree, same round-1 query pass — dispatches on re-evaluation.
    assert!(
        fa.symbols().iter().any(|s| s.name == "made"
            && matches!(&s.namespace, crate::model::file_analysis::Namespace::Framework { id } if id == "test-widget")),
        "widget plugin gated on the bridged parent must dispatch in a later round; symbols: {:?}",
        fa.symbols().iter().map(|s| &s.name).collect::<Vec<_>>()
    );
}

/// Trigger gating is per MATCH SITE package, not per file: the same
/// verb in a non-firing package stays silent.
#[test]
fn pattern_dispatch_gates_per_package() {
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(WidgetPlugin::new()));
    let source = "package A;\nuse parent 'Widget::Base';\n$w->finish_widget;\npackage B;\n$w->finish_widget;\n";
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, source.as_bytes(), Arc::new(reg));

    let made: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "made")
        .collect();
    assert_eq!(
        made.len(),
        1,
        "only package A (isa Widget::Base) fires the gated pattern; got {:?}",
        made
    );
    assert_eq!(
        made[0].package.as_deref(),
        Some("A"),
        "the emission lands in the firing package"
    );
}

/// End-to-end through the bundled registry: the ResultDDL DSL's
/// paren-less `col`/relationship calls synthesize accessors via the
/// ported pattern (UsesModule gating + ambiguous-call shape + `str`
/// projection, all through the real dispatcher).
#[test]
fn resultddl_pattern_synthesizes_accessors_end_to_end() {
    let fa = build_fa(
        "package My::Schema::Result::Thing;\n\
         use DBIx::Class::ResultDDL -V2;\n\
         table 'things';\n\
         col text => text;\n\
         has_many searches => { text => 'SearchTerm.text' };\n",
    );
    let ddl_syms: Vec<&str> = fa
        .symbols()
        .iter()
        .filter(|s| {
            matches!(&s.namespace, crate::model::file_analysis::Namespace::Framework { id } if id == "dbic-resultddl")
        })
        .map(|s| s.name.as_str())
        .collect();
    assert!(
        ddl_syms.contains(&"text") && ddl_syms.contains(&"searches"),
        "col + has_many accessors expected; got {:?}",
        ddl_syms
    );
    assert!(
        !ddl_syms.contains(&"things"),
        "`table` is not a declarator verb; got {:?}",
        ddl_syms
    );
}

/// Pluggable diagnostics: a pattern selects the sites, on_match
/// decides, `EmitAction::Diagnostic` rides `FileAnalysis` into the
/// publish path. The data-printer debug-left-in lint is the demo.
#[test]
fn plugin_diagnostic_lint_end_to_end() {
    let fa = build_fa("use DDP;\nmy $x = { a => 1 };\np $x;\nnp($x);\nprint $x;\n");
    let codes: Vec<(&str, &str)> = fa
        .plugin.diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.plugin_id.as_str()))
        .collect();
    assert_eq!(
        codes,
        vec![
            ("ddp-debug-left", "data-printer"),
            ("ddp-debug-left", "data-printer")
        ],
        "one lint per p/np call, none for print; got {:?}",
        fa.plugin.diagnostics
    );
    assert_eq!(fa.plugin.diagnostics[0].severity, crate::model::file_analysis::LintSeverity::Info);
    assert!(fa.plugin.diagnostics[0].message.contains("`p`"));

    // The gate: same calls in a file that never imports DDP stay silent
    // (the plugin's trigger is Always for its completion hook, so the
    // import check lives in on_match).
    let fa = build_fa("my $x = 1;\np $x;\n");
    assert!(
        fa.plugin.diagnostics.is_empty(),
        "no DDP import, no lint; got {:?}",
        fa.plugin.diagnostics
    );
}

/// The render half: plugin diagnostics come out of `collect_diagnostics`
/// with the plugin id as source and the severity mapped.
#[test]
fn plugin_diagnostics_render_through_collect() {
    let fa = build_fa("use DDP;\np $x;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = crate::lsp::symbols::collect_diagnostics(&fa, &idx, Default::default());
    let lint = diags
        .iter()
        .find(|d| {
            matches!(&d.code, Some(tower_lsp::lsp_types::NumberOrString::String(c)) if c == "ddp-debug-left")
        })
        .expect("ddp lint should render");
    assert_eq!(lint.source.as_deref(), Some("perl-lsp/data-printer"));
    assert_eq!(
        lint.severity,
        Some(tower_lsp::lsp_types::DiagnosticSeverity::INFORMATION)
    );
}

// ---- #receiver-isa? deferred predicate ----
//
// The gate is NOT a match-time filter: it routes DispatchCall
// emissions onto the ReceiverGated query-time seam
// (docs/adr/receiver-gated-dispatch.md), same as dispatch_verbs().

struct QueuePlugin {
    triggers: Vec<Trigger>,
    patterns: Vec<PatternSpec>,
}

impl QueuePlugin {
    fn new() -> Self {
        Self {
            triggers: vec![Trigger::Always],
            patterns: vec![PatternSpec {
                triggers: None,
                name: "enqueue".into(),
                query: r#"
                    (method_call_expression
                      invocant: (_) @recv
                      method: (_) @verb (#eq? @verb "enqueue_thing")
                      (#receiver-isa? @recv "Widget::Queue")
                      arguments: (_) @args
                    ) @call
                "#
                .into(),
                projections: {
                    let mut m = std::collections::HashMap::new();
                    m.insert("task".to_string(), vec![crate::build::plugin::Projection::Str]);
                    m
                },
                receiver: None,
            bind_args: Some(crate::build::plugin::ArgBinding { of: "args".into(), names: [("task".to_string(), crate::model::file_analysis::SlotPlace::FromStart(0))].into() }),
                expect: vec![],
            }],
        }
    }
}

impl FrameworkPlugin for QueuePlugin {
    fn id(&self) -> &str {
        "test-queue"
    }
    fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }
    fn patterns(&self) -> &[PatternSpec] {
        &self.patterns
    }
    fn on_match(&self, _pattern: &str, m: &MatchContext) -> Vec<EmitAction> {
        let Some(crate::build::plugin::CaptureValue::One(task)) = m.captures.get("task") else {
            return vec![];
        };
        let Some(name) = task.string_value.clone() else {
            return vec![];
        };
        let warning = EmitAction::Diagnostic {
            message: format!("queued `{name}`"),
            span: task.span,
            severity: crate::model::file_analysis::LintSeverity::Hint,
            code: "queued".into(),
        };
        vec![warning, EmitAction::DispatchCall {
            name: name.into(),
            dispatcher: "enqueue_thing".into(),
            owner: crate::model::file_analysis::HandlerOwner::Class("Widget::Queue".into()),
            span: task.span,
            args: None,
            qualifier: None,
        }]
    }
}

fn build_queue_fa(source: &str) -> FileAnalysis {
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(QueuePlugin::new()));
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build_with_plugins(&tree, source.as_bytes(), Arc::new(reg))
}

fn dispatch_refs(fa: &FileAnalysis) -> Vec<String> {
    fa.refs()
        .iter()
        .filter(|r| matches!(&r.kind, crate::model::file_analysis::RefKind::DispatchCall { .. }))
        .map(|r| r.target_name.clone())
        .collect()
}

#[test]
fn receiver_isa_gate_defers_dispatch_to_query_time() {
    let fa = build_queue_fa(
        "package P;\nmy $q = Widget::Queue->new;\n$q->enqueue_thing('resize');\n",
    );
    // The DispatchCall was NOT applied directly: it is held on the receiver.
    assert!(dispatch_refs(&fa).is_empty(), "a gated match's DispatchCall must not materialize at build time");
    assert_eq!(fa.plugin.gated_emissions.len(), 1, "one held emission expected");
    let gate = fa.plugin.gated_emissions[0].receiver_isa.as_ref().expect("held on its receiver");
    assert_eq!(gate.class, "Widget::Queue");
    // The receiver types as exactly the gate class, so a reader's view
    // applies it (local walk, no module index needed).
    let view = fa.with_view_verdicts(&fa.view_verdicts(None));
    assert_eq!(dispatch_refs(&view), vec!["resize".to_string()]);
}

/// A warning under the gate shows where the receiver is of the class.
#[test]
fn a_warning_under_a_receiver_gate_shows_where_the_gate_holds() {
    let warnings = |receiver: &str| -> Vec<String> {
        let fa = build_queue_fa(&format!("package P;\nmy $q = {receiver};\n$q->enqueue_thing('resize');\n"));
        fa.plugin_findings(None).settled.into_iter().map(|d| format!("{} {}", d.code, d.message)).collect()
    };
    assert_eq!(warnings("Widget::Queue->new"), ["queued queued `resize`"]);
    assert_eq!(warnings("My::Other->new"), [""; 0]);
    assert_eq!(warnings("shift"), [""; 0]);
}

#[test]
fn receiver_isa_gate_blocks_foreign_receiver() {
    let fa = build_queue_fa(
        "package P;\nmy $q = My::Other->new;\n$q->enqueue_thing('resize');\n",
    );
    // Held (build time never judges) …
    assert_eq!(fa.plugin.gated_emissions.len(), 1);
    // … and a receiver typed as an unrelated class never fires it.
    let view = fa.with_view_verdicts(&fa.view_verdicts(None));
    assert!(dispatch_refs(&view).is_empty(), "a foreign receiver class must not unlock the gated payload");
}

#[test]
fn receiver_isa_gate_holds_on_an_untyped_receiver() {
    let fa = build_queue_fa("package P;\nsub go { my ($q) = @_; $q->enqueue_thing('resize'); }\n");
    assert_eq!(fa.plugin.gated_emissions.len(), 1);
    let view = fa.with_view_verdicts(&fa.view_verdicts(None));
    assert!(dispatch_refs(&view).is_empty(), "an untyped receiver holds the emission");
}

/// Declares `throw_io` in the package that `use`s `Thrower`, from a
/// pattern: the emission lands after the walk, as Exception::Class's
/// `alias` subs do in a plugin.
struct ThrowerPlugin {
    triggers: Vec<Trigger>,
    patterns: Vec<PatternSpec>,
}

impl ThrowerPlugin {
    fn new() -> Self {
        Self {
            triggers: vec![Trigger::UsesModule("Thrower".into())],
            patterns: vec![PatternSpec {
                triggers: None,
                name: "use_thrower".into(),
                query: r#"((use_statement) @use (#match? @use "^use Thrower"))"#.into(),
                projections: Default::default(),
                receiver: None,
                bind_args: None,
                expect: vec![],
            }],
        }
    }
}

impl FrameworkPlugin for ThrowerPlugin {
    fn id(&self) -> &str {
        "test-thrower"
    }
    fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }
    fn patterns(&self) -> &[PatternSpec] {
        &self.patterns
    }
    fn on_match(&self, _pattern: &str, m: &MatchContext) -> Vec<EmitAction> {
        vec![EmitAction::Symbol {
            name: "throw_io".into(),
            kind: crate::model::file_analysis::SymKind::Sub,
            span: m.span,
            selection_span: m.span,
            detail: crate::model::file_analysis::SymbolDetail::Sub {
                params: vec![],
                is_method: false,
                doc: None,
                opaque_return: false,
                is_constant: false,
                lexical: false,
                returns_own_keys: false,
                installs: None,
                prototype: None,
            },
            return_type: None,
            display: None,
            hide_in_outline: false,
            verb: None,
        }]
    }
}

/// A bare `throw_io;` names the sub a pattern emission declared, although
/// the walk reached it before the emission: it resolves as `throw_io()`
/// does, to that sub. Only in the package the sub was declared in.
#[test]
fn bare_call_of_a_pattern_declared_sub_is_a_function_call() {
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(ThrowerPlugin::new()));
    let source = "package App;\nuse Thrower;\nthrow_io;\nthrow_io();\npackage Other;\nthrow_io;\n";
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, source.as_bytes(), Arc::new(reg));

    let calls: Vec<(usize, Option<String>)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "throw_io" && fa.is_function_call(r, None))
        .map(|r| (r.span.start.row, fa.call_package(r, None).map(|p| p.into_owned())))
        .collect();
    assert!(
        calls.contains(&(2, Some("App".into()))),
        "the bare call in App binds to App's throw_io; got {:?}",
        calls
    );
    assert!(calls.iter().any(|(row, _)| *row == 3), "the call with parentheses keeps its ref; got {:?}", calls);
    assert!(
        !calls.iter().any(|(row, _)| *row == 5),
        "a bare word in a package without the sub is no call; got {:?}",
        calls
    );

    // goto-def from the bare word lands on the declaration, as from the call.
    let decl = fa.find_definition(tree_sitter::Point::new(3, 2), None).expect("throw_io() resolves");
    assert_eq!(fa.find_definition(tree_sitter::Point::new(2, 2), None), Some(decl));
    assert_eq!(fa.find_definition(tree_sitter::Point::new(5, 2), None), None, "Other's bare word names nothing");
    assert!(fa.rename_kind_at(tree_sitter::Point::new(5, 2), None).is_none(), "Other's bare word has no identity");
}

/// A `MethodCallRef` whose receiver is the value at a span reaches the class
/// that value has, whichever expression it is.
#[test]
fn a_method_call_ref_receiver_can_be_a_value() {
    let plugin = r#"
        fn id() { "later" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { ["Always"] }
        fn patterns() {
            [ #{ name: "later", query: `
(function_call_expression
  function: (_) @f (#eq? @f "call_later")
  arguments: (_) @args) @call`,
                 bind_args: #{ of: "args", names: #{ obj: #{ from_start: 0 }, method: #{ from_start: 1 } } },
                 projections: #{ method: ["str", "content_span"] } } ]
        }
        fn on_match(name, m) {
            [ #{ MethodCallRef: #{
                method_name: m.captures.method.str,
                receiver: #{ At: m.captures.obj.span },
                span: m.captures.method.content_span,
            } } ]
        }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin, engine).expect("plugin loads");
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(plugin));
    let reg = Arc::new(reg);
    for receiver in ["$obj", "Worker->new", "Worker->new->itself", "make()", "Worker", "$class", "$flag ? $obj : Worker->new"] {
        let src = format!(
            "package Worker;\nsub new {{ bless {{}}, shift }}\nsub itself {{ my $self = shift; $self }}\nsub go {{ 1 }}\n\
             package main;\nsub make {{ Worker->new }}\nmy $obj = Worker->new;\nmy $class = 'Worker';\nmy $flag = shift;\n\
             call_later({receiver}, 'go');\n"
        );
        let tree = create_parser().parse(&src, None).unwrap();
        let fa = build_with_plugins(&tree, src.as_bytes(), reg.clone());
        let call = fa
            .refs()
            .iter()
            .find(|r| r.target_name == "go" && matches!(r.kind, RefKind::MethodCall { .. }))
            .expect("the plugin's ref");
        assert_eq!(
            fa.method_call_invocant_type(call, None).and_then(|t| t.class_name().map(str::to_string)).as_deref(),
            Some("Worker"),
            "{receiver}"
        );
    }
}

/// A handler's owner written as the receiver's span is that receiver's class,
/// also where nothing else in the file reads the expression.
#[test]
fn a_handler_owner_span_is_read_as_a_receiver() {
    let plugin = r#"
        fn id() { "bus" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { ["Always"] }
        fn patterns() {
            [ #{ name: "listen", query: `
(function_call_expression
  function: (_) @f (#eq? @f "listen")
  arguments: (_) @args) @call`,
                 bind_args: #{ of: "args", names: #{ bus: #{ from_start: 0 }, event: #{ from_start: 1 } } },
                 projections: #{ event: ["str", "content_span"] } } ]
        }
        fn on_match(name, m) {
            [ #{ DispatchCall: #{
                name: m.captures.event.str,
                dispatcher: "listen",
                owner: #{ Receiver: #{ at: m.captures.bus.span } },
                span: m.captures.event.content_span,
            } } ]
        }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin, engine).expect("plugin loads");
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(plugin));
    let reg = Arc::new(reg);
    for bus in ["$bus", "Bus->new", "Bus", "$flag ? $bus : Bus->new"] {
        let src = format!(
            "package Bus;\nsub new {{ bless {{}}, shift }}\npackage main;\nmy $bus = Bus->new;\nmy $flag = shift;\n\
             listen({bus}, 'one');\n"
        );
        let tree = create_parser().parse(&src, None).unwrap();
        let fa = build_with_plugins(&tree, src.as_bytes(), reg.clone());
        let call = fa
            .refs()
            .iter()
            .find(|r| r.target_name == "one" && matches!(r.kind, RefKind::DispatchCall { .. }))
            .expect("the plugin's ref");
        let Some(HandlerOwner::Receiver(owner)) = call.handler_owner() else { panic!("{bus}: {:?}", call.binding) };
        assert_eq!(fa.expr_type_at_span(owner.at, None).and_then(|t| t.class_name().map(str::to_string)).as_deref(), Some("Bus"), "{bus}");
    }
}

/// Loads a plugin that emits one info diagnostic per bound capture, named by
/// it, for `places` of a `note(...)` call; the captures `src` binds.
fn bound_in(places: &str, src: &str) -> Result<Vec<String>, String> {
    let plugin = format!(
        r#"
        fn id() {{ "note" }}
        fn api() {{ 2 }}
        fn language() {{ "perl" }}
        fn triggers() {{ ["Always"] }}
        fn checks() {{ [ #{{ name: "n" }} ] }}
        fn patterns() {{
            [ #{{ name: "note", query: `
(function_call_expression
  function: (_) @f (#eq? @f "note")
  arguments: (_) @args) @call`,
                 bind_args: #{{ of: "args", names: {places} }} }} ]
        }}
        fn on_match(name, m) {{
            let out = [];
            for bound in ["one", "last"] {{
                let c = m.captures[bound];
                if c != () {{
                    out += #{{ Diagnostic: #{{ message: bound + "=" + c.text, span: c.span, code: "n", severity: "info" }} }};
                }}
            }}
            out
        }}
    "#
    );
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(&plugin, engine)?;
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(plugin));
    let tree = create_parser().parse(src, None).unwrap();
    let fa = build_with_plugins(&tree, src.as_bytes(), Arc::new(reg));
    Ok(fa.plugin.diagnostics.iter().map(|d| d.message.clone()).collect())
}

/// A bound argument is counted by the values a call passes, from either end,
/// and one the call does not say the place of is not guessed at.
#[test]
fn bound_arguments_count_values() {
    let places = "#{ one: #{ from_start: 1 }, last: #{ from_end: 0 } }";
    let bound = |src: &str| bound_in(places, src).expect("plugin loads");
    assert_eq!(bound("note('a', $b, 'c');"), ["one=$b", "last='c'"]);
    assert_eq!(bound("note(('a', ($b)), 'c');"), ["one=$b", "last='c'"]);
    assert_eq!(bound("note(@some, $b, 'c');"), ["last='c'"]);
    assert_eq!(bound("note('a', $b, @rest);"), ["one=$b", "last=@rest"]);
    assert_eq!(bound("note('a');"), ["last='a'"]);
}

#[test]
fn a_bound_name_is_one_argument() {
    let err = bound_in("#{ one: #{ any: true } }", "").unwrap_err();
    assert!(err.contains("pattern `note`") && err.contains("`one`"), "{err}");
}

/// A diagnostic under a name `checks()` does not list is dropped; the rest of
/// what the hook returned stands.
#[test]
fn a_diagnostic_names_a_listed_check() {
    let plugin = r#"
        fn id() { "note" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { ["Always"] }
        fn checks() { [ #{ name: "todo-left" } ] }
        fn patterns() { [ #{ name: "note", query: "(function_call_expression) @call" } ] }
        fn on_match(name, m) {
            [
                #{ Diagnostic: #{ message: "misspelt", span: m.span, code: "todo-lfet" } },
                #{ Diagnostic: #{ message: "listed", span: m.span, code: "todo-left" } },
            ]
        }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin, engine).expect("loads")));
    let src = "note(1);";
    let tree = create_parser().parse(src, None).unwrap();
    let fa = build_with_plugins(&tree, src.as_bytes(), Arc::new(reg));
    let said: Vec<&str> = fa.plugin.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(said, ["listed"]);
}

/// What the plugin below says of `src`: each answer it was given, as
/// `capture: answer`, one warning for each.
fn told_on_check(pattern: &str, asks: &str, src: &str) -> Vec<String> {
    let plugin = format!(
        r#"
        fn id() {{ "mail" }}
        fn api() {{ 2 }}
        fn language() {{ "perl" }}
        fn triggers() {{ ["Always"] }}
        fn checks() {{ [ #{{ name: "bad-mail", on: "send", asks: {asks} }} ] }}
        fn patterns() {{ [ #{{ name: "send", query: `{pattern}`, bind_args: #{{ of: "args", names: #{{ to: #{{ from_start: 0 }} }} }} }} ] }}
        fn on_check(name, site) {{
            let out = [];
            for capture in site.keys() {{
                for ask in site[capture].keys() {{
                    if ask == "span" {{ continue; }}
                    out += #{{ span: site[capture].span, severity: "warning", message: `${{capture}}.${{ask}}: ${{site[capture][ask]}}` }};
                }}
            }}
            out
        }}
    "#
    );
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let mut reg = PluginRegistry::new();
    reg.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(&plugin, engine).expect("loads")));
    let reg = Arc::new(reg);
    let tree = create_parser().parse(src, None).unwrap();
    let fa = build_with_plugins(&tree, src.as_bytes(), reg.clone());
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let found = crate::lsp::symbols::found_by_plugins(&reg, &fa, &idx);
    assert!(found.iter().all(|d| d.source.as_deref() == Some("perl-lsp/mail")));
    found.iter().map(|d| d.message.clone()).collect()
}

const SEND: &str = r#"(method_call_expression
    invocant: (_) @mailer
    method: (_) @m (#eq? @m "send")
    arguments: (_) @args) @call"#;

/// The answer comes from what the variable holds, not from how the call is
/// written.
#[test]
fn a_plugin_check_is_told_whether_a_value_is_undef() {
    let told = |to: &str| told_on_check(SEND, "#{ to: [\"undef\"] }", &format!("sub find {{ return undef if $_[0]; return 'a@b' }}\n{to}\n$m->send($to);\n"));
    assert_eq!(told("my $to = find($id);"), ["to.undef: maybe"]);
    assert_eq!(told("my $to = undef;"), ["to.undef: yes"]);
    assert_eq!(told("my $to = 'a@b';"), ["to.undef: no"]);
    assert_eq!(told("my ($to) = @_;"), ["to.undef: unknown"]);
}

#[test]
fn a_plugin_check_is_told_the_strings_and_whether_the_code_runs() {
    let asks = "#{ to: [\"strs\", \"runs\"] }";
    assert_eq!(told_on_check(SEND, asks, "my $to = $x ? 'a' : 'b';\n$m->send($to);\n"), [r#"to.runs: true"#, r#"to.strs: ["a", "b"]"#]);
    assert_eq!(told_on_check(SEND, asks, "my $to = 'a';\nif (ref $to) { $m->send($to); }\n")[0], "to.runs: false");
}

/// `isa` answers for the classes the plugin names, a subclass included.
#[test]
fn a_plugin_check_is_told_what_an_object_is() {
    let told = |to: &str| {
        let classes = "package Address; sub new { bless {}, shift }\npackage Address::Work; our @ISA = 'Address';\npackage Phone; sub new { bless {}, shift }\npackage main;\n";
        told_on_check(SEND, "#{ to: [#{ isa: [\"Address\"] }] }", &format!("{classes}$m->send({to});\n"))
    };
    assert_eq!(told("Address::Work->new"), [r#"to.isa: #{"Address": "yes"}"#]);
    assert_eq!(told("Phone->new"), [r#"to.isa: #{"Address": "no"}"#]);
    assert_eq!(told("$_[0]"), [r#"to.isa: #{"Address": "unknown"}"#]);
}

/// A match under `#receiver-isa?` is asked about only where the gate holds.
#[test]
fn a_plugin_check_waits_for_its_patterns_gate() {
    let gated = SEND.replace("arguments:", "(#receiver-isa? @mailer \"Mailer\")\n    arguments:");
    let told = |mailer: &str| {
        let classes = "package Mailer; sub new { bless {}, shift }\npackage Radio; sub new { bless {}, shift }\npackage main;\n";
        told_on_check(&gated, "#{ to: [\"undef\"] }", &format!("{classes}my $m = {mailer}->new;\n$m->send(undef);\n"))
    };
    assert_eq!(told("Mailer"), ["to.undef: yes"]);
    assert_eq!(told("Radio"), [""; 0]);
}
