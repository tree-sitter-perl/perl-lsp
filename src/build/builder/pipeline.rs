//! Build entry points and the fixed-order phase driver
//! (`build_with_plugins_inner`), plus the walk-time `TypeConstraint`
//! push helpers and the one-shot witness-bag seed.

use super::*;
use crate::model::file_analysis::{PrototypeFacts, PrototypeRow};
use crate::util::timings::CurrentFileScope;

/// Build `file`, whose text is `source`. `imported` is the prototypes other
/// files give the subs this one calls (`FileAnalysis::imported_prototypes`),
/// which the analysis keeps as what it was read with.
///
/// Taking the scope is what makes every build name its file: there is no
/// production entry without one.
pub fn build_file(file: &CurrentFileScope, tree: &Tree, source: &[u8], imported: &[PrototypeRow]) -> FileAnalysis {
    build_named(file, tree, source, plugin_registry(crate::model::conventions::PERL_LANGUAGE), Reading { imported, ..Reading::default() })
}

/// [`build_file`] with the caller's plugins in place of the served set.
pub fn build_file_with_plugins(file: &CurrentFileScope, tree: &Tree, source: &[u8], plugins: Arc<PluginRegistry>) -> FileAnalysis {
    build_named(file, tree, source, plugins, Reading::default())
}

fn build_named(file: &CurrentFileScope, tree: &Tree, source: &[u8], plugins: Arc<PluginRegistry>, read: Reading<'_>) -> FileAnalysis {
    let mut analysis = build_with_plugins_inner(tree, source, plugins, read);
    analysis.set_origin(file.path());
    analysis
}

/// A text of no file.
#[cfg(test)]
pub fn build(tree: &Tree, source: &[u8]) -> FileAnalysis {
    build_with_plugins(tree, source, plugin_registry(crate::model::conventions::PERL_LANGUAGE))
}

/// [`build`], read with `imported` as [`build_file`] is.
#[cfg(test)]
pub fn build_with_prototypes(tree: &Tree, source: &[u8], imported: &[PrototypeRow]) -> FileAnalysis {
    let read = Reading { imported, ..Reading::default() };
    build_with_plugins_inner(tree, source, plugin_registry(crate::model::conventions::PERL_LANGUAGE), read)
}

/// A tree as Perl reads it, and what the file as written says of prototypes.
pub struct AsRead {
    pub tree: Tree,
    prototypes: PrototypeFacts,
}

/// Parse `source` as Perl reads it: the first parse, then the reparse phase
/// (`docs/adr/reparse-stratification.md`). A holder that keeps its tree across
/// edits — the open document — parses here, so the cursor tier reads the same
/// tree the analysis was built from, and hands the result to
/// [`build_as_read`]. `old` is the previous tree with the edit already applied,
/// `imported` as [`build_file`] takes it.
pub fn parse_as_read(
    parser: &mut tree_sitter::Parser,
    source: &[u8],
    old: Option<&Tree>,
    imported: &[PrototypeRow],
) -> Option<AsRead> {
    let first = parser.parse(source, old)?;
    let plugins = plugin_registry(crate::model::conventions::PERL_LANGUAGE);
    let mut survey_of = super::prototypes::PrototypeSurvey::default();
    let depth = survey(first.root_node(), |n| survey_of.visit(n, source));
    let prototypes = survey_of.facts(source, &plugins, imported);
    let corrected = if depth > MAX_CST_DEPTH {
        None
    } else {
        reparse_for_prototypes(&first, source, &survey_of, &plugins, imported)
    };
    drop(survey_of);
    Some(AsRead { tree: corrected.map_or(first, |(tree, _)| tree), prototypes })
}

/// [`build_file`] for a tree [`parse_as_read`] made: the reparse phase has run.
pub fn build_as_read(file: &CurrentFileScope, read: &AsRead, source: &[u8]) -> FileAnalysis {
    let AsRead { tree, prototypes } = read;
    let read = Reading { imported: &prototypes.read_with, as_read: Some(prototypes), extra_re_fold: false, written_by_plugins: false };
    build_named(file, tree, source, plugin_registry(crate::model::conventions::PERL_LANGUAGE), read)
}

/// What a build reads its tree with.
#[derive(Clone, Copy, Default)]
pub(super) struct Reading<'a> {
    /// The prototypes other files give the subs this one calls.
    imported: &'a [PrototypeRow],
    /// The tree already carries the reparse phase's text, and the file as
    /// written says this.
    as_read: Option<&'a PrototypeFacts>,
    extra_re_fold: bool,
    /// The source is what plugins say of a file ([`Builder::plugin_code`]).
    written_by_plugins: bool,
}

/// Sanity ceiling on CST depth, checked before the walk starts.
///
/// It is not what keeps the process alive: the walk is iterative (`walk.rs`),
/// and what recurses over the tree runs on a stack sized for its depth
/// (`with_stack_for`), so a deep file is analyzed rather than refused. This
/// bounds the absurd: past this point a file is not source anyone wrote, and
/// analyzing it buys nothing while costing time and memory for its depth.
///
/// Against real input: the deepest of 138,806 CPAN files is 247 levels, and
/// the deepest generated artifact seen is 5,336.
pub(crate) const MAX_CST_DEPTH: usize = 100_000;

/// Depth of the tree under `root`, calling `visit` on every node on the way
/// — one iterative pass for every whole-tree screen the build needs.
pub(crate) fn survey<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>)) -> usize {
    let mut cursor = root.walk();
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    visit(root);
    loop {
        if cursor.goto_first_child() {
            visit(cursor.node());
            depth += 1;
            if depth > max_depth {
                max_depth = depth;
            }
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                visit(cursor.node());
                break;
            }
            if !cursor.goto_parent() {
                return max_depth;
            }
            depth -= 1;
        }
    }
}

/// Every `s///e` replacement parsed as Perl over the file's own bytes
/// (tree-sitter included ranges), so its nodes index `source` and the walk
/// visits them as code. Each comes with the forest index of the parse that
/// holds its replacement node (0 is the main tree); replacements nested
/// inside one are parsed after it, so a host always precedes its guests.
/// `depth` is the main tree's; the second answer is how deep the forest goes,
/// each guest on top of its host.
fn parse_eval_replacements(ranges: Vec<tree_sitter::Range>, source: &[u8], depth: usize) -> (Vec<(usize, tree_sitter::Range, Tree)>, usize) {
    let mut out = Vec::new();
    let mut depths = vec![depth];
    let mut pending: Vec<(usize, tree_sitter::Range)> = ranges.into_iter().map(|r| (0, r)).collect();
    if pending.is_empty() {
        return (out, depth);
    }
    super::with_fragment_parser(|parser| {
        while let Some((host, range)) = pending.pop() {
            if parser.set_included_ranges(&[range]).is_err() {
                continue;
            }
            let Some(code) = parser.parse(source, None) else { continue };
            let index = out.len() + 1;
            let own = survey(code.root_node(), |n| {
                if let Some(r) = crate::cst::eval_replacement(n, source) {
                    pending.push((index, r.range()));
                }
            });
            depths.push(depths[host] + own);
            out.push((host, range, code));
        }
    });
    (out, depths.into_iter().max().unwrap_or(depth))
}

/// Honest degradation for a tree too deep to walk: no analysis, and a
/// first-line diagnostic saying so. Killing the server (the alternative)
/// is never the right trade for one generated/non-Perl file.
fn too_deep_analysis(tree: &Tree, source: &[u8], depth: usize) -> FileAnalysis {
    log::warn!(
        "CST depth {} exceeds MAX_CST_DEPTH ({}); skipping analysis of this file \
         (deeply nested generated or non-Perl content)",
        depth,
        MAX_CST_DEPTH
    );
    let mut fa = FileAnalysis::new(crate::model::file_analysis::FileAnalysisParts {
        scopes: vec![Scope {
            id: ScopeId(0),
            parent: None,
            kind: ScopeKind::File,
            span: node_to_span(tree.root_node()),
            package: Some("main".to_string()),
            owner: None,
            implicit_receiver: false,
            runs_on: None,
            closed: false,
            in_place: false,
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
        }]
        .into(),
        plugin: crate::model::file_analysis::PluginFacts {
            diagnostics: vec![PluginDiagnostic {
                message: format!(
                    "analysis skipped: parse tree depth {} exceeds the {} limit \
                     (deeply nested generated or non-Perl content)",
                    depth, MAX_CST_DEPTH
                ),
                span: Span {
                    start: Point { row: 0, column: 0 },
                    end: Point { row: 1, column: 0 },
                },
                severity: crate::model::file_analysis::LintSeverity::Warning,
                code: crate::model::checks::Check::CstTooDeep.name().to_string(),
                plugin_id: "core".to_string(),
            }],
            ..Default::default()
        },
        pack: crate::model::file_analysis::PackFacts {
            names: crate::model::conventions::PERL_SPELLINGS,
            ..Default::default()
        },
        ignores: ignores_of(tree, source),
        ..Default::default()
    });
    fa.finalize_post_walk();
    fa
}

pub(crate) static COMMENTS_SCM: &str = include_str!("../../../queries/perl/comments.scm");

fn ignores_of(tree: &Tree, source: &[u8]) -> Vec<crate::model::file_analysis::IgnoreComment> {
    crate::build::ignore_comments::ignore_comments(tree.root_node(), source, COMMENTS_SCM)
}

/// The compiled `@flow` query (`queries/perl/flow.scm`), compiled once.
/// `Query::new` is expensive and `build` runs per file — see `warm_flow_query`
/// for why this is warmed at startup rather than lazily on the first build.
///
/// Each capture id comes with its parsed `Capture`, so the minter matches the
/// closed vocabulary instead of spellings. The document is compiled into the
/// binary, so a capture outside the vocabulary — or one the minter does not
/// read — is a constant defect: it panics here, on the first build any test
/// runs, rather than extracting nothing.
pub(super) fn flow_query() -> (&'static tree_sitter::Query, &'static [crate::build::query_extract::Capture]) {
    use crate::build::query_extract::Capture;
    use std::sync::OnceLock;
    static FLOW_QUERY: OnceLock<(tree_sitter::Query, Vec<Capture>)> = OnceLock::new();
    let (query, caps) = FLOW_QUERY.get_or_init(|| {
        let lang: tree_sitter::Language = ts_parser_perl::LANGUAGE.into();
        let query = tree_sitter::Query::new(&lang, FLOW_SCM).expect("queries/perl/flow.scm compiles");
        let caps = flow_capture_table(&query).unwrap_or_else(|e| panic!("queries/perl/flow.scm: {e}"));
        (query, caps)
    });
    (query, caps)
}

static FLOW_SCM: &str = include_str!("../../../queries/perl/flow.scm");

/// The `@flow` document's text, for the walk that concatenates it with the
/// plugin patterns (`pattern_dispatch::walk_queries`).
pub(super) fn flow_source() -> &'static str {
    FLOW_SCM
}

/// The flow minter's capture table: each capture id's parsed `Capture`, or
/// the first capture it would not read.
pub(super) fn flow_capture_table(
    query: &tree_sitter::Query,
) -> Result<Vec<crate::build::query_extract::Capture>, String> {
    use crate::build::query_extract::{Capture, FlowCap};
    query
        .capture_names()
        .iter()
        .map(|n| match Capture::parse(n) {
            Ok(c @ Capture::Flow(FlowCap::Target | FlowCap::Clear | FlowCap::Rebind | FlowCap::Pass | FlowCap::Source)) => Ok(c),
            _ => Err(format!("`@{n}` is not a capture the flow minter reads")),
        })
        .collect()
}

/// Force the flow query to compile now, off the parallel per-file path.
pub(crate) fn warm_flow_query() {
    let _ = flow_query();
}

/// [`build`] with a deterministic plugin set.
#[cfg(test)]
pub fn build_with_plugins(
    tree: &Tree,
    source: &[u8],
    plugins: Arc<PluginRegistry>,
) -> FileAnalysis {
    build_with_plugins_inner(tree, source, plugins, Reading::default())
}

/// The texts plugins write about a file, as a file of their own.
pub(super) fn build_plugin_code(tree: &Tree, source: &[u8]) -> FileAnalysis {
    build_with_plugins_inner(tree, source, Arc::new(PluginRegistry::new()), Reading { written_by_plugins: true, ..Reading::default() })
}

/// Test-only entry: build the file, then run the fold's passes
/// (`run_fold_passes`) one extra time before finalizing.
///
/// The fold is fully idempotent: the resulting
/// `FileAnalysis` is byte-identical to a plain `build_with_plugins(...)`
/// call — same `type_provenance`, same `sub_return_type_at_arity`
/// answers, same witness counts. Every pass clears its prior outputs
/// before re-emitting, so each fact lands in the bag exactly once
/// however many times the passes run.
/// The `post_walk_fold_is_observably_idempotent` invariant test
/// asserts the answer-level guarantee directly.
#[cfg(test)]
pub(crate) fn build_with_plugins_extra_re_fold(
    tree: &Tree,
    source: &[u8],
    plugins: Arc<PluginRegistry>,
) -> FileAnalysis {
    build_with_plugins_inner(tree, source, plugins, Reading { extra_re_fold: true, ..Reading::default() })
}

pub(super) fn build_with_plugins_inner(
    tree: &Tree,
    source: &[u8],
    plugins: Arc<PluginRegistry>,
    reading: Reading<'_>,
) -> FileAnalysis {
    let _scope = crate::util::ghost_stats::BuildScope::start(
        crate::util::timings::current_file(),
        source.len(),
    );
    let fa = build_once(tree, source, plugins, reading);
    crate::build::equiv_dump::record(source, None, &fa);
    fa
}

/// The tree with the parentheses the file's unary prototypes imply, and its
/// depth. `None` when no call reads differently, or when the corrected text
/// parses with more errors than the file as written: a half-typed statement
/// keeps the first tree.
fn reparse_for_prototypes(
    tree: &Tree,
    source: &[u8],
    survey_of: &super::prototypes::PrototypeSurvey<'_>,
    plugins: &PluginRegistry,
    imported: &[PrototypeRow],
) -> Option<(Tree, usize)> {
    let ins = survey_of.plan(source, plugins, imported);
    if ins.is_empty() {
        return None;
    }
    crate::util::ghost_stats::count_by("prototype_reparse_sites", ins.len() as u64 / 2);
    crate::util::ghost_stats::timed("prototype_reparse", || {
        let corrected =
            super::with_fragment_parser(|p| super::prototypes::parse_with_insertions(p, source, &ins, tree))?;
        let broken = |n: Node<'_>| n.is_error() || n.is_missing();
        let mut errors = 0usize;
        let depth = survey(corrected.root_node(), |n| errors += broken(n) as usize);
        if errors > 0 {
            let mut before = 0usize;
            survey(tree.root_node(), |n| before += broken(n) as usize);
            if errors > before {
                return None;
            }
        }
        Some((corrected, depth))
    })
}

/// One build, read again once when the walk finds prototypes the file's
/// own `use` lines did not bring: a kit plugin's `use` (`use Clove::Test`
/// standing for a module some plugin states prototypes for) arrives during
/// the walk, after the reparse phase read the tree, so the calls it makes
/// block-first or unary read as written until the file is reparsed with that
/// module in force. Once is enough: the second walk makes the same `use`s.
fn build_once(tree: &Tree, source: &[u8], plugins: Arc<PluginRegistry>, reading: Reading<'_>) -> FileAnalysis {
    let fa = build_pass(tree, source, plugins.clone(), reading, &[]);
    let walked: Vec<String> = fa
        .symbols()
        .every()
        .filter(|s| s.kind == SymKind::Module && matches!(s.namespace, Namespace::Framework { .. }))
        .map(|s| s.name.clone())
        .filter(|m| plugins.stub_subs().any(|s| &s.package == m))
        .collect();
    if walked.is_empty() {
        return fa;
    }
    // The tree as parsed, before the reparse phase's text.
    let fresh;
    let first = match reading.as_read {
        None => tree,
        Some(_) => match super::with_fragment_parser(|p| p.parse(source, None)) {
            Some(t) => {
                fresh = t;
                &fresh
            }
            None => return fa,
        },
    };
    let mut plain = super::prototypes::PrototypeSurvey::default();
    survey(first.root_node(), |n| plain.visit(n, source));
    let mut kit = super::prototypes::PrototypeSurvey::default();
    survey(first.root_node(), |n| kit.visit(n, source));
    kit.add_modules(&walked);
    if kit.plan(source, &plugins, reading.imported) == plain.plan(source, &plugins, reading.imported) {
        return fa;
    }
    crate::util::ghost_stats::count_by("prototype_reparse_after_walk", 1);
    build_pass(first, source, plugins, Reading { as_read: None, ..reading }, &walked)
}

fn build_pass(
    tree: &Tree,
    source: &[u8],
    plugins: Arc<PluginRegistry>,
    reading: Reading<'_>,
    walked: &[String],
) -> FileAnalysis {
    let Reading { imported, as_read, extra_re_fold, written_by_plugins } = reading;
    // Cheap structural bound, measured iteratively so it is safe on exactly
    // the trees it screens (`MAX_CST_DEPTH`).
    let mut evals = Vec::new();
    let mut prototypes = super::prototypes::PrototypeSurvey::default();
    let unreadable = crate::cst::unreadable_spans(tree.root_node());
    let depth = survey(tree.root_node(), |n| {
        if let Some(r) = crate::cst::eval_replacement(n, source) {
            evals.push(r.range());
        }
        prototypes.visit(n, source);
    });
    prototypes.add_modules(walked);
    if depth > MAX_CST_DEPTH {
        return too_deep_analysis(tree, source, depth);
    }
    // The reparse phase: every reader below sees the tree the file's
    // prototypes imply (`docs/adr/reparse-stratification.md`).
    let corrected = match as_read {
        Some(_) => None,
        None => reparse_for_prototypes(tree, source, &prototypes, &plugins, imported),
    };
    let prototypes = match as_read {
        Some(facts) => facts.clone(),
        None => prototypes.facts(source, &plugins, imported),
    };
    let (tree, depth) = match &corrected {
        Some((corrected, depth)) => {
            evals.clear();
            survey(corrected.root_node(), |n| {
                if let Some(r) = crate::cst::eval_replacement(n, source) {
                    evals.push(r.range());
                }
            });
            (corrected, *depth)
        }
        None => (tree, depth),
    };
    let (eval_trees, depth) = parse_eval_replacements(evals, source, depth);
    if depth > MAX_CST_DEPTH {
        return too_deep_analysis(tree, source, depth);
    }
    let parsed = Parsed { tree, eval_trees, prototypes, unreadable, extra_re_fold, written_by_plugins };
    crate::util::stack::with_stack_for(depth, || read_parsed(parsed, source, plugins))
}

/// What a build reads, parsed and measured.
struct Parsed<'t> {
    tree: &'t Tree,
    /// `parse_eval_replacements`' answer.
    eval_trees: Vec<(usize, tree_sitter::Range, Tree)>,
    prototypes: PrototypeFacts,
    unreadable: Vec<Span>,
    extra_re_fold: bool,
    written_by_plugins: bool,
}

/// The walk and every pass after it. Runs on a stack that holds a recursion
/// as deep as the trees (`with_stack_for`).
fn read_parsed(parsed: Parsed<'_>, source: &[u8], plugins: Arc<PluginRegistry>) -> FileAnalysis {
    let Parsed { tree, eval_trees, prototypes, unreadable, extra_re_fold, written_by_plugins } = parsed;
    let syntax = crate::cst::SyntaxForest::with_injections(
        tree.root_node(),
        eval_trees
            .iter()
            .map(|(host, range, t)| crate::cst::Injection {
                host: *host,
                replaces: range.start_byte..range.end_byte,
                root: t.root_node(),
            })
            .collect(),
    );
    let topic_dsls: Vec<plugin::TopicRouteDsl> =
        plugins.all().filter_map(|pl| pl.topic_route_dsl()).collect();
    let mut b = Builder {
        source,
        syntax: &syntax,
        scopes: Default::default(),
        symbols: Default::default(),
        owner_scope: std::collections::HashMap::new(),
        refs: Default::default(),
        plugin_code: Default::default(),
        callback_contracts: std::collections::HashMap::new(),
        runs_now: Vec::new(),
        method_or_helper_subs: Vec::new(),
        arg_window_seeds: Vec::new(),
        plain_called_subs: std::collections::HashSet::new(),
        fold_ranges: Vec::new(),
        unreadable,
        imports: Default::default(),
        pending_call_arg_keys: Vec::new(),
        pending_value_call_keys: Vec::new(),
        registered_inputs: Vec::new(),
        input_aliases: Vec::new(),
        input_index: Default::default(),
        framework_read: std::collections::HashSet::new(),
        sub_tail: std::collections::HashMap::new(),
        slot_write_rhs_span: std::collections::HashMap::new(),
        literal_slot_writes: Vec::new(),
        setter_writes: Vec::new(),
        pod_texts: Vec::new(),
        package_parents: Default::default(),
        package_uses: std::collections::HashMap::new(),
        use_dedup: std::collections::HashSet::new(),
        dispatch_dedup: std::collections::HashSet::new(),
        framework_modes: std::collections::HashMap::new(),
        consts: Default::default(),
        glob_aliases: Vec::new(),
        unread_installs: Vec::new(),
        glob_copies: Vec::new(),
        glob_installs: Default::default(),
        taken_subs: Default::default(),
        name_histories: Default::default(),
        declarations_settled: false,
        forward_declarations: Vec::new(),
        accessor_unions: Vec::new(),
        declared_constants: std::collections::HashMap::new(),
        export_member_sites: Vec::new(),
        exported_subs: Default::default(),
        export: Vec::new(),
        export_ok: Vec::new(),
        export_tags: std::collections::HashMap::new(),
        export_tag_takes: Vec::new(),
        export_writes: Vec::new(),
        reexport_modules: Vec::new(),
        lib_roots: Vec::new(),
        file_loads: Vec::new(),
        computed_subs: Vec::new(),
        unread_exports: Default::default(),
        name_guards: Vec::new(),
        plugin_namespaces: Vec::new(),
        type_provenance: std::collections::HashMap::new(),
        bag: crate::model::witnesses::WitnessBag::of_source(source),
        vars_bound: false,
        unresolved_expr_nodes: Vec::new(),
        gate_calls: Vec::new(),
        package_framework: std::collections::HashMap::new(),
        blessing_packages: std::collections::HashSet::new(),
        scope_stack: Vec::new(),
        scope_opened: vec![u32::MAX; syntax.len()],
        written_around: Default::default(),
        scopes_around: Default::default(),
        reruns: Default::default(),
        // Perl's implicit top-level package. Without this seed,
        // top-level scripts (`Mojolicious::Lite` apps, one-off
        // `.pl` files) have `current_package = None` until they
        // hit an explicit `package` statement — which means
        // `package_uses` never records the file's `use` lines and
        // `Trigger::UsesModule` plugin triggers don't fire. Same
        // as Perl's own runtime: every script starts in `main`.
        current_package: Some("main".to_string()),
        written_by_plugins,
        next_scope_id: 0,
        next_symbol_id: 0,
        namespace_ranges: Default::default(),
        open_sections: Default::default(),
        package_regions: Vec::new(),
        plugins,
        dispatch_manifest: std::collections::HashMap::new(),
        load_manifest: std::collections::HashMap::new(),
        type_constraint_names: std::collections::HashSet::new(),
        ref_tag_functions: Vec::new(),
        rails: Vec::new(),
        meta_methods: Vec::new(),
        param_type_manifest: std::collections::HashMap::new(),
        config_slots: std::collections::HashMap::new(),
        param_type_wildcards: Vec::new(),
        plugin_loads: Vec::new(),
        loader_config_params: Vec::new(),
        flow_edges: Vec::new(),
        flow_matches: None,
        any_requires_action_attr: false,
        provisional_dispatches: Vec::new(),
        gated_emissions: Vec::new(),
        method_call_invocant: std::collections::HashMap::new(),
        attr_projections: Default::default(),
        escape_recorded: std::collections::HashMap::new(),
        run_before: Default::default(),
        control_roles: std::cell::OnceCell::new(),
        separator_writes: std::cell::OnceCell::new(),
        cond_ways: Default::default(),
        one_texts: Default::default(),
        past_exits: Default::default(),
        flow_edge_sites: Vec::new(),
        whole_escapes: std::collections::HashSet::new(),
        lexical_copies: Vec::new(),
        place_copies: Vec::new(),
        copy_escapes: std::collections::HashMap::new(),
        other_copy_outs: std::collections::HashSet::new(),
        alias_groups: std::collections::HashMap::new(),
        alias_writes: Vec::new(),
        alias_part_writes: Vec::new(),
        stored_aliases: std::collections::HashMap::new(),
        stored_writes: Vec::new(),
        role_requires: std::collections::HashMap::new(),
        dynamic_dispatch_sites: 0,
        role_maker_modules: std::collections::HashSet::new(),
        framework_mode_modules: std::collections::HashMap::new(),
        framework_bases: std::collections::HashMap::new(),
        composed_roles: std::collections::HashMap::new(),
        ctor_key_options: std::collections::HashMap::new(),
        fill_options: std::collections::HashMap::new(),
        constructor_runners: std::collections::HashMap::new(),
        modified_methods: std::collections::HashSet::new(),
        declared_fills: Vec::new(),
        param_fields: std::collections::HashMap::new(),
        extended_packages: std::collections::HashSet::new(),
        role_packages: std::collections::HashSet::new(),
        topic_group_spans: Vec::new(),
        topic_verb_calls: Vec::new(),
        route_bases: Vec::new(),
        plugin_diagnostics: Vec::new(),
        check_sites: Vec::new(),
        topic_dsls,
        reassigning_refs: Vec::new(),
        key_writes: Vec::new(),
        part_writes: Vec::new(),
        handed_on: Vec::new(),
        given_back: Vec::new(),
        vivified: Default::default(),
        escape_writes: Default::default(),
        blesses_of_variables: Vec::new(),
        call_writes: Vec::new(),
        name_writes: Vec::new(),
        text_runs: Vec::new(),
        element_aliases: Vec::new(),
        references: Vec::new(),
        escapes: Vec::new(),
        topic_rebinds: Vec::new(),
        method_call_args: std::collections::HashMap::new(),
        method_call_demand: std::collections::HashMap::new(),
        call_refs: std::collections::HashMap::new(),
        receiver_words: std::collections::HashSet::new(),
        element_key_refs: std::collections::HashMap::new(),
        keyed_reads: Vec::new(),
        held_literals: Vec::new(),
        element_value_keys: Vec::new(),
        call_sites: Vec::new(),
        method_call_ref_dedup: std::collections::HashSet::new(),
        tag_narrowings: Vec::new(),
        ref_tag_sites: Vec::new(),
        pending_narrowings: Vec::new(),
        walk_clock: 0,
        narrowing_at: None,
        partition_guards: Vec::new(),
        place_disturbances: None,
        untaken_proofs: Vec::new(),
        guard_seeds: Vec::new(),
        part_reads: Vec::new(),
        narrowed_arms: Default::default(),
        rebinds: Default::default(),
        value_writes: Default::default(),
        filled_undefs: Default::default(),
        guard_sites: Vec::new(),
        reference_uses: Vec::new(),
        sub_needs: Vec::new(),
        arrow_deref_sites: Vec::new(),
        anon_sub_symbols: std::collections::HashMap::new(),
        wrappers: Default::default(),
        wrapping_bodies: Vec::new(),
        expr_type_depth: 0,
        walk_stack: Vec::new(),
    };
    b.dispatch_manifest = by_method(b.plugins.dispatch_verbs(), |v| &v.slot);
    b.load_manifest = by_method(b.plugins.load_verbs(), |v| &v.slot);
    b.type_constraint_names = b
        .plugins
        .type_constraint_names()
        .map(|s| s.to_string())
        .collect();
    b.rails = b.plugins.rails().cloned().collect();
    b.meta_methods = b.plugins.meta_methods().map(|s| s.to_string()).collect();
    b.ref_tag_functions = b.plugins.ref_tag_functions().cloned().collect();
    b.role_maker_modules
        .extend(b.plugins.role_makers().map(|s| s.to_string()));
    b.framework_mode_modules = b
        .plugins
        .framework_mode_makers()
        .filter_map(|m| match FrameworkMode::from_flavor(&m.flavor) {
            Some(mode) => Some((
                m.module.clone(),
                FrameworkModeGrant { mode, imports: m.imports.clone(), base: m.base.clone(), inputs: m.inputs.clone(), ctor_key_option: m.ctor_key_option.clone(), fills: m.fills.clone() },
            )),
            None => {
                log::error!(
                    "framework_mode_makers: unknown flavor `{}` for module `{}` — entry dropped",
                    m.flavor,
                    m.module
                );
                None
            }
        })
        .collect();
    for pt in b.plugins.param_types() {
        match &pt.method {
            Some(name) => {
                b.param_type_manifest
                    .entry(name.clone())
                    .or_default()
                    .push(pt.clone());
            }
            None => b.param_type_wildcards.push(pt.clone()),
        }
    }
    for slot in b.plugins.load_verbs().filter_map(|v| v.config_to.as_ref()?.config().ok()) {
        let named = b.config_slots.entry(slot.method.clone()).or_default();
        if !named.contains(&slot) {
            named.push(slot);
        }
    }
    for (plugin_id, contract) in b.plugins.callback_contracts() {
        let (plugin::OverrideTarget::Method { name, .. } | plugin::OverrideTarget::Sub { name, .. }) = &contract.slot.target;
        b.callback_contracts.entry(name.clone()).or_default().push((plugin_id.to_string(), contract.clone()));
    }
    b.any_requires_action_attr = b
        .param_type_manifest
        .values()
        .flatten()
        .any(|r| r.requires_action_attr)
        || b.param_type_wildcards
            .iter()
            .any(|r| r.requires_action_attr);

    // Create file-level scope and walk
    let file_scope = b.push_scope(ScopeKind::File, tree.root_node(), None);
    bphase!("walk", b.drive_walk(tree.root_node()));
    // Still inside the file scope: synthesize Sub symbols for AutoLoader /
    // SelfLoader packages whose real definitions live in the `data_section`
    // after `__END__` (or `__DATA__`). Runs here so `package_uses` /
    // `package_parents` (the AutoLoader-backed gate) are fully populated and
    // the synthesized symbols attach to the file scope, like every other
    // top-level sub.
    b.synthesize_autoloader_data_subs(tree);
    b.bind_glob_copies();

    // Query-declared plugin capture (SPIKE): dispatch plugin patterns
    // against the finished tree. Post-walk so package ranges, uses,
    // and constant folds are complete; still inside the file scope
    // (emissions need an open scope stack).
    bphase!("pattern_dispatch", b.dispatch_pattern_plugins());
    b.link_topic_route_bases();
    // After every walk- and pattern-time parent, so the framework base
    // is the MRO's last stop, behind the package's roles.
    b.apply_framework_bases();

    b.pop_scope();
    let _ = file_scope;
    b.bind_walk_witnesses();
    b.settle_declarations();

    // Before the invocants: an exported sub is called without one.
    b.fold_export_writes();
    b.bind_callback_contracts();
    b.state_wrapping_bodies();
    b.guess_invocants();
    b.flag_receiver_symbols();

    // Post-pass 1: resolve variable refs -> Symbol bindings
    bphase!("resolve_variable_refs", b.resolve_variable_refs());
    let reassigned_vars: std::collections::HashSet<SymbolId> =
        b.reassigning_refs.iter().filter_map(|&i| b.refs[i].resolved_symbol()).collect();

    // Value-flow capture: run the declarative `@flow` query (the assignment
    // SHAPES) and mint FlowEdges with the builder's own scope. Provenance-only
    // for now (no lowering) — the shapes' types still come from the walk; this
    // proves the query path before it subsumes the manual minting.
    bphase!("alias_groups", b.close_alias_groups());
    bphase!("flow_query", b.mint_flow_edges_via_query());
    b.mint_topic_reads();

    // Narrowing cutoffs: now that the FlowEdges exist, truncate each recognized
    // narrowed region at the first edge that rebinds its subject (the
    // edge-driven replacement for the `cst::rebinds_scalar` walk) and emit.
    // A loop or pass alias written writes what its list hands on; its
    // writes cut narrowings as any write does.
    b.lay_restored_elements();
    b.lay_conditional_target_writes();
    b.lay_reference_writes();
    b.lay_call_argument_part_writes();
    b.lay_string_edits();
    b.lay_untraced_writes();
    b.lay_element_alias_writes();
    bphase!("narrowing_cutoffs", b.apply_narrowing_cutoffs());

    // Where paths rejoin, a rebound variable holds every path's value: the
    // joins, minted once from the control document and the bound writes.
    b.record_argument_aliases();
    bphase!("assemble_joins", b.assemble_joins());
    // A place the file says nothing of has nothing to add to its reads, and an
    // access nobody read as a value (a write's target) has no read to add to.
    let mut part_reads = std::mem::take(&mut b.part_reads);
    use crate::model::witnesses::WitnessAttachment;
    part_reads.retain(|(span, place)| {
        let place = WitnessAttachment::Place(Box::new(place.clone()));
        !b.bag.for_attachment(&WitnessAttachment::Expr(*span)).is_empty()
            && (!b.bag.for_attachment(&place).is_empty() || b.bag.is_used(&WitnessAttachment::Uses(Box::new(place))))
    });
    b.bag.read_parts_as_places(part_reads);
    b.state_constructors(&reassigned_vars);

    // Export-list member refs: a `@EXPORT` / `@EXPORT_OK` / `%EXPORT_TAGS`
    // member naming a local sub gets a FunctionCall ref back to it. Runs
    // post-walk because subs are usually declared after the export list.
    b.emit_export_member_refs();

    // Post-pass 2: each key on a lexical's hash joins that lexical's group.
    b.group_lexical_hash_keys();
    b.bind_collected_keys();
    b.install_input_keys();

    // Compute per-package framework facts BEFORE return-type fold so
    // the bag-aware reducer has the right context. Mirrors the data
    // the framework-accessor synthesis already consumed during the walk.
    b.package_framework = b
        .framework_modes
        .iter()
        .map(|(pkg, mode)| (pkg.clone(), mode.fact()))
        .collect();

    // Plugin `overrides()` manifests run first. They pin return
    // types inference can't reach (`Mojolicious::Routes::Route::_route`
    // returning $self via an array-slice idiom). Provenance is
    // recorded in `type_provenance` (PluginOverride) so
    // `--dump-package` can answer "why does this return X?".
    bphase!("apply_type_overrides", b.apply_type_overrides());

    // Post-walk bag-population pass: ref-derived facts that don't
    // need walk-time visibility — invocant-mutation facts from
    // hash-key writes. Variable witnesses for TCs and walk-time idiom witnesses
    // (branch arms, arity gating) are already in `b.bag` — pushed
    // live during the walk.
    bphase!("populate_witness_bag", b.populate_witness_bag());
    // Past the write surveys, since an argument written over is no longer the
    // one the call passed, and past the typeglobs, which say what a name runs.
    bphase!("sub_needs", b.mint_sub_needs());
    // From here the scopes and frameworks are settled, so the fold's queries
    // can share answers until the build returns.
    let _fold_memo = crate::model::witnesses::FoldMemoScope::enter();

    // Forward-reference resolution: walk-time `expr_payload` arms for
    // `function_call_expression` / `bareword` / `scoped_identifier` did
    // a `self.symbols.iter().find` against a partial symbol table.
    // Forward-defined callees (Perl's `sub a { b() } sub b {…}` pattern,
    // canonically Carp's `longmess` → `longmess_heavy`) produced no
    // witness. The walk queued each missing lookup; resolve them now
    // against the final symbol table, and leave what is still unresolved
    // to the cross-file lookup (`Callee::Function { local: None }`).
    bphase!("resolve_fwd_expr_witnesses", b.resolve_forward_expr_witnesses());

    // The fold's passes, once each (`run_fold_passes`).
    let call_sites = crate::cst::NodeFacts::new(syntax.len(), std::mem::take(&mut b.call_sites));
    bphase!("run_fold_passes", b.run_fold_passes());
    // Test-only: run the passes again over the settled bag, to pin that
    // they are clear-and-emit (`build_with_plugins_extra_re_fold`).
    if extra_re_fold {
        b.run_fold_passes();
    }

    // Post-pass: emit `HashKeyAccess` refs for even-position stringy
    // args on every resolved `MethodCall` ref (`MooApp->new(name => 'alice')`,
    // helper-emitted controllers, etc.): a single post-walk pass that
    // reads each ref's call site.
    bphase!("emit_mc_arg_keys", b.emit_method_call_arg_keys(&call_sites));

    let name_guards = b.settle_name_guards(&call_sites);

    b.bind_element_value_keys();
    // Every holding key's ref exists by now: a call's argument keys are
    // the last minted, just above.
    b.emit_held_literal_keys();

    // A returned lexical's keys are the sub's returned keys.
    bphase!("bind_returned_keys", b.bind_returned_keys());

    // A registered callback's keys are its registration's.
    bphase!("adopt_registered_inputs", b.adopt_registered_inputs());

    b.mint_forward_declarations();

    // Post-pass 5: fill in tail POD docs for subs that didn't get preceding doc
    bphase!("resolve_tail_pod_docs", b.resolve_tail_pod_docs());

    // A deref site's diagnostics read a value on its receiver (undef,
    // optional, a guard-proved rep), and a place holds a value only where a
    // guard narrowed it: the deref's own rep observation can't fire one. A
    // place site nothing narrows is dropped here rather than carried per
    // file — FHEM minted 73k of them and paid +3% peak RSS for none firing
    // (2026-10-30). A method receiver's place is read for the same value
    // (a class to dispatch on), so one nothing narrows goes back to its name.
    {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let valued: std::collections::HashSet<&crate::model::file_analysis::Place> = b
            .bag
            .all()
            .iter()
            .filter(|w| {
                w.payload.is_stated()
                    || matches!(w.payload, WitnessPayload::Projected { .. } | WitnessPayload::Blessed { .. } | WitnessPayload::Edge(WitnessAttachment::Join { .. }))
            })
            .filter_map(|w| match &w.attachment {
                WitnessAttachment::Place(p) => Some(&**p),
                _ => None,
            })
            .collect();
        // A variable's value reaches it through edges as well, so only a
        // part of one needs a value fact of its own to be worth keeping.
        b.arrow_deref_sites.retain(|s| s.place.path.is_empty() || valued.contains(&*s.place));
        b.arrow_deref_sites.shrink_to_fit();
        for r in b.refs.every_mut() {
            if let RefKind::MethodCall { invocant, .. } | RefKind::FieldAccess { invocant, .. } = &mut r.kind {
                if let crate::model::conventions::Invocant::Place { name, place } = invocant {
                    if !valued.contains(&**place) {
                        *invocant = crate::model::conventions::Invocant::written(name, &crate::model::conventions::PERL_SPELLINGS);
                    }
                }
            }
        }
    }

    let packages = b.package_facts();
    let receiver_owners = crate::model::file_analysis::receiver_owner_sites(
        b.symbols.every().map(|s| &s.detail),
        b.refs.every().map(|r| &r.binding),
        &b.gated_emissions,
    );
    let mut fa = FileAnalysis::new(crate::model::file_analysis::FileAnalysisParts {
        scopes: b.scopes,
        symbols: b.symbols,
        refs: b.refs.into_vec(),
        ref_delegates: Default::default(),
        fold_ranges: b.fold_ranges,
        unreadable: b.unreadable,
        ignores: ignores_of(tree, source),
        prototypes,
        imports: b.imports,
        packages: packages.into(),
        export: b.export,
        export_ok: b.export_ok,
        export_tags: b.export_tags,
        reexport_modules: b.reexport_modules,
        lib_roots: b.lib_roots,
        file_loads: b.file_loads,
        computed_subs: b.computed_subs,
        unread_exports: b.unread_exports,
        name_guards,
        plugin: crate::model::file_analysis::PluginFacts {
            namespaces: b.plugin_namespaces,
            loads: b.plugin_loads,
            diagnostics: b.plugin_diagnostics,
            check_sites: b.check_sites,
            receiver_owners,
            gated_emissions: b.gated_emissions,
            rails: b.rails,
            meta_methods: b.meta_methods,
        },
        // The pack lane is empty for Perl: no macros, no include graph,
        // no template params, no `std::move`.
        pack: crate::model::file_analysis::PackFacts {
            names: crate::model::conventions::PERL_SPELLINGS,
            ..Default::default()
        },
        type_provenance: b.type_provenance,
        namespace_ranges: b.namespace_ranges,
        witnesses: b.bag.with_code(b.plugin_code.analysed()),
        provisional_dispatches: b.provisional_dispatches,
        guard_sites: b.guard_sites,
        sub_needs: b.sub_needs,
        arrow_deref_sites: b.arrow_deref_sites,
        attr_projections: b.attr_projections,
        reassigned_vars,
        dynamic_dispatch_sites: b.dynamic_dispatch_sites,
        column_keyed_verbs: b.plugins.column_keyed_verbs(),
        containers: b.plugins.containers(),
        loader_config_params: b.loader_config_params,
        flow_edges: b.flow_edges,
    });
    // Finalize: owner fixup, target stamping, and the base-count seals.
    bphase!("finalize_post_walk", fa.finalize_post_walk());

    fa
}

impl<'a> Builder<'a> {
    /// Push a `TypeConstraint` shape into the witness bag. Mirrors `FileAnalysis::push_type_constraint`'s
    /// shape (the FA helper handles enrichment-time pushes after the
    /// builder's bag has been moved into the FA).
    pub(crate) fn push_type_constraint(&mut self, tc: TypeConstraint) {
        self.push_type_constraint_from(tc, crate::model::witnesses::WitnessSource::Builder("type_constraint".into()));
    }

    /// The reset marker for a plain assignment to an already-bound name:
    /// zero-width at the site, a `WitnessPayload::Reset`.
    /// `FrameworkAwareTypeFold` reads it as the cutoff every earlier belief
    /// dies at, and as the value only when nothing typed lands at or after
    /// it. Idempotent per site.
    pub(crate) fn push_reset_marker(&mut self, variable: String, scope: ScopeId, at: Point) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let w = self.bound_witness(Witness {
            attachment: WitnessAttachment::Variable { name: variable, scope },
            source: WitnessSource::Builder(crate::model::witnesses::RESET_SOURCE.into()),
            payload: WitnessPayload::Reset,
            span: Span { start: at, end: at },
        });
        if !self.bag.starting_at(&w.attachment, at).any(|have| have.span == w.span && matches!(have.payload, WitnessPayload::Reset)) {
            self.bag.push(w);
        }
    }

    /// Push a witness, a variable's keyed to its binding (`bound_witness`).
    pub(crate) fn push_witness(&mut self, w: crate::model::witnesses::Witness) -> usize {
        let w = self.bound_witness(w);
        self.bag.push(w)
    }

    /// The walk keys a variable's facts by the scope they are made in: a
    /// fact can precede the declaration it is about (a sub's invocant is
    /// typed before its `my ($self) = @_` is visited). Once the walk is
    /// done every declaration exists, so its facts move onto their
    /// bindings here, and every later push binds as it goes.
    pub(super) fn bind_walk_witnesses(&mut self) {
        let mut bag = std::mem::take(&mut self.bag);
        bag.rewrite(|w| {
            crate::model::file_analysis::bind_variable_witness(w, &self.scopes, |n, at, sc| self.binding_of(n, at, sc));
        });
        self.bag = bag;
        self.vars_bound = true;
    }

    /// A variable's facts live on the place its name binds to
    /// (`bind_variable_witness`). During the walk a fact stays where it was
    /// made (`bind_walk_witnesses`).
    pub(crate) fn bound_witness(&self, mut w: crate::model::witnesses::Witness) -> crate::model::witnesses::Witness {
        if self.vars_bound {
            crate::model::file_analysis::bind_variable_witness(&mut w, &self.scopes, |n, at, sc| self.binding_of(n, at, sc));
        }
        w
    }

    /// What `name`, written at `at` in `scope`, binds to, and the scope
    /// that binding lives in.
    pub(crate) fn binding_of(&self, name: &str, at: Point, scope: ScopeId) -> (crate::model::file_analysis::Binding, ScopeId) {
        let binding = self.binding_key_in(name, at, scope);
        let home = self.home_of(&binding, scope);
        (binding, home)
    }

    /// The scope `binding`, named from `scope`, lives in.
    pub(crate) fn home_of(&self, binding: &crate::model::file_analysis::Binding, scope: ScopeId) -> ScopeId {
        use crate::model::file_analysis::Binding;
        match binding {
            Binding::Lexical(sym) | Binding::Receiver(sym) => self.symbols[sym.0 as usize].scope,
            Binding::Arguments(callable) => *callable,
            Binding::Package(..) => crate::model::file_analysis::outermost_scope(&self.scopes, scope),
        }
    }

    pub(super) fn push_type_constraint_from(
        &mut self,
        tc: TypeConstraint,
        source: crate::model::witnesses::WitnessSource,
    ) {
        self.push_witness(tc.witness(source));
    }

    /// `push_type_constraint` for a value the registry builds at query time
    /// (a literal's structure over its elements' edges).
    pub(crate) fn push_value_witness(
        &mut self,
        variable: String,
        scope: ScopeId,
        at: Point,
        payload: crate::model::witnesses::WitnessPayload,
    ) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: variable, scope },
            source: WitnessSource::Builder("type_constraint".into()),
            payload,
            span: Span { start: at, end: at },
        });
    }

    /// The per-package table as the walk has it so far — the one fold of
    /// the builder's lanes, read by the window seed and the final assembly.
    pub(super) fn package_facts(&self) -> std::collections::HashMap<String, PackageFacts> {
        PackageFacts::fold(
            self.package_parents.to_map(),
            self.package_uses.clone(),
            self.package_framework.clone(),
            self.role_requires.clone(),
            self.role_packages.clone(),
            self.package_parents.dynamic().clone(),
            self.blessing_packages.clone(),
        )
    }

    /// `@_` at every sub entry: the windows the walk saw a head for, and
    /// at every other sub the window headed by the invocant when the sub is
    /// a `method`, or guessed when it is any other named sub (decided where
    /// it is read, `Question::ReadsAsMethod`).
    fn seed_arg_windows(&mut self) {
        let facts = self.package_facts();
        let walk_seeds = std::mem::take(&mut self.arg_window_seeds);
        let seeded = |scope: &crate::model::file_analysis::Scope| walk_seeds.iter().any(|(s, ..)| *s == scope.id);
        let method_names = self.method_call_names();
        let mut heads = Vec::new();
        for i in 0..self.scopes.len() {
            let scope = &self.scopes[i];
            let (is_method, named) = match &scope.kind {
                ScopeKind::Method { .. } => (true, None),
                ScopeKind::Sub { name } if name == crate::model::conventions::ANONYMOUS_SUB => (false, None),
                ScopeKind::Sub { name } => (false, Some(name.as_str())),
                _ => continue,
            };
            // The class a sub belongs to is its symbol's (`sub Foo::bar`
            // is `Foo`'s), not the package in force around it.
            let owner_pkg = scope.owner.and_then(|o| self.symbols[o.0 as usize].package.clone());
            let (Some(pkg), false) = (owner_pkg.or_else(|| scope.package.clone()), seeded(scope)) else { continue };
            let class_pkg = facts.get(&pkg).is_some_and(PackageFacts::is_class);
            let (id, span) = (scope.id, scope.span);
            if is_method {
                heads.push((id, span, Some(pkg), None));
            } else if let Some(name) = named {
                let said = if self.is_plain_helper(&pkg, name, &method_names) {
                    crate::model::file_analysis::InvocantSaid::Function
                } else {
                    crate::model::file_analysis::InvocantSaid::Unsaid { local_class: class_pkg }
                };
                heads.push((id, span, Some(pkg), Some(said)));
            } else {
                heads.push((id, span, None, None));
            }
        }
        for (id, span, window, guess) in walk_seeds {
            self.push_arg_window(id, span, window, guess);
        }
        for (id, span, pkg, guess) in heads {
            let head = pkg.map(crate::model::witnesses::StatedType::first_param);
            self.push_arg_window(id, span, head.into_iter().collect(), guess);
        }
    }

    /// Post-walk pass: ref-derived facts that don't need walk-time
    /// visibility — invocant-mutation facts on hash-key writes. Variable
    /// witnesses for TCs and walk-time idiom witnesses (branch arms,
    /// arity gating) are already in the bag — pushed live during the
    /// walk via `push_type_constraint` and `bag.push` from the emit
    /// sites.
    ///
    /// Method-call return edges (`Expression(refidx) → Edge(Member{package, method})`)
    /// are emitted later, by `emit_method_call_return_edges` in the fold.
    /// A sub a glob installs is the sub it is handed, named or written in
    /// place: calling it returns what that one returns and ends as it ends.
    /// Only a sub this file declares is followed; any other source leaves the installed
    /// name stating nothing.
    fn seed_glob_aliases(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let every = super::ArmRuns::always();
        let aliases = std::mem::take(&mut self.glob_aliases);
        for (alias, source) in &aliases {
            let source = match source {
                super::GlobSource::Written(sub) => Some(*sub),
                super::GlobSource::Named(pkg, name, at) => match self.held_by(name, pkg, *at) {
                    super::HeldBy::Sub(sub) if sub != *alias => Some(sub),
                    _ => None,
                },
            };
            let Some(source) = source else { continue };
            // A source that is an install itself hands on what it was handed.
            let body = self.symbols[source.0 as usize].detail.installed_here().unwrap_or(source);
            self.symbols.edit(*alias, |s| {
                if let SymbolDetail::Sub { installs, .. } = s.detail {
                    *installs = (body != *alias).then(|| Box::new(Installs::Here(body)));
                }
            });
            let span = self.symbols[alias.0 as usize].span;
            self.push_return_arm(*alias, span, WitnessPayload::Edge(WitnessAttachment::Symbol(source)), every);
            self.push_witness(Witness {
                attachment: WitnessAttachment::SymbolEffects(*alias),
                source: WitnessSource::Builder("glob_alias".into()),
                payload: WitnessPayload::Edge(WitnessAttachment::SymbolEffects(source)),
                span,
            });
        }
    }

    /// Which declaration of each sub's name answers for it, now that the
    /// file has been read to its end.
    fn settle_declarations(&mut self) {
        let when: Vec<(SymbolId, crate::model::file_analysis::SymbolFlags)> = self
            .symbols
            .every()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
            .map(|s| (s.id, self.installed_when(s.span)))
            .filter(|(_, when)| !when.is_empty())
            .collect();
        for (id, when) in when {
            self.symbols.edit(id, |s| *s.flags |= when);
        }
        self.symbols.settle_declarations(&self.scopes);
        self.declarations_settled = true;
        self.name_histories = self.symbols.histories(&self.scopes, |sub| self.glob_installs.contains(&sub));
        self.bind_held_calls();
    }

    /// Say on each free call that runs a sub its name does not keep which
    /// one that is.
    fn bind_held_calls(&mut self) {
        use crate::model::file_analysis::split_qualified;
        if self.name_histories.is_empty() {
            return;
        }
        let spellings = &crate::model::conventions::PERL_SPELLINGS;
        let mut held = Vec::new();
        for (i, r) in self.refs.every().enumerate().filter(|(_, r)| matches!(r.kind, RefKind::FunctionCall)) {
            let (qualifier, name) = split_qualified(&r.target_name, spellings);
            let package = match r.resolved_package() {
                Some(package) => package,
                None => qualifier.map_or_else(|| self.import_scope_at(r.span.start).package(), super::visit_use::qualifier_package),
            };
            if !self.name_histories.contains_key(&(package.to_string(), name.to_string())) {
                continue;
            }
            let Some(at) = self.syntax.covering(r.span.start, r.span.end) else { continue };
            let left_with = self.symbols.qualified_callables(name, package).next().map(|s| s.id);
            if let super::HeldBy::Sub(sub) = self.held_by(name, package, at.ts()) {
                if left_with != Some(sub) {
                    held.push((i, package.to_string(), sub));
                }
            }
        }
        for (i, package, sub) in held {
            self.refs[i].bind_held_sub(package, sub);
        }
    }

    /// A name more than one declaration may hold (`sub f {…}` and a `*f =
    /// sub {…}` some call makes) runs whichever was given last, and when that
    /// was is not ours to order: a call reaches the callable that answers for
    /// the name, so each alternate is one more way out of it. An install that
    /// states nothing leaves the answer open, never what the others say, and
    /// so does one given a value that is no sub when read.
    fn join_alternates(&mut self) {
        use crate::model::witnesses::{Callee, StatedType, WitnessAttachment, WitnessPayload};
        let every = super::ArmRuns::always();
        for super::UnreadInstall { name: (package, name), value, assign } in std::mem::take(&mut self.unread_installs) {
            let Some(held) = self.symbols.callables_in(&name, Some(&package)).next().map(|s| s.id) else { continue };
            let gives = value.map_or_else(
                || StatedType::unknown().into(),
                |value| {
                    self.emit_expr_witness(value);
                    let held = WitnessAttachment::Expr(node_to_span(value));
                    WitnessPayload::Invoke { callee: Callee::Runs(held), receiver: None, args: None, demand: None }
                },
            );
            self.join_alternate(held, node_to_span(assign), gives);
        }
        for (held, other) in self.symbols.alternates() {
            let arms = WitnessAttachment::SymbolReturnArm(held);
            if self.glob_installs.contains(&held) && self.bag.iter_attachment(&arms).next().is_none() {
                self.push_return_arm(held, self.symbols[held.0 as usize].span, StatedType::unknown().into(), every);
            }
            let span = self.symbols[other.0 as usize].span;
            self.join_alternate(held, span, WitnessPayload::Edge(WitnessAttachment::Symbol(other)));
        }
    }

    /// `held` may be the sub installed at `span` instead, which gives `gives`
    /// and may end any way.
    fn join_alternate(&mut self, held: SymbolId, span: Span, gives: crate::model::witnesses::WitnessPayload) {
        use crate::model::witnesses::{Effect, Ends, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        self.push_return_arm(held, span, gives, super::ArmRuns::always());
        self.push_witness(Witness {
            attachment: WitnessAttachment::SymbolEffects(held),
            source: WitnessSource::Builder("glob_install".into()),
            payload: WitnessPayload::Effect(Effect::Ends(Ends::all())),
            span,
        });
    }

    /// File every write through a value read out of storage on its slot's
    /// `SlotWrites`: the writes made through no variable (`stored_writes`),
    /// and each write through a scalar declared holding such a value and
    /// never reassigned (`my $h = $self->{s}; $h->{k} = …`). Whose object
    /// each write's root is stays the slot read's to ask, with the index.
    // TODO(accessor-result-writes): a write through `$o->m`'s result lands
    // on slot `m`, which is where a `has` accessor keeps its value. Rule: it
    // lands on the slot `m`'s return reads (a `reader => 'get_x'` accessor,
    // a hand-written `sub items { $_[0]{_items} }`), and on nothing when `m`
    // returns a fresh value.
    fn emit_stored_writes(&mut self, bindings: &[(crate::model::file_analysis::Binding, ScopeId)]) {
        use crate::model::witnesses::{KeyExtension, SlotValue, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let values = crate::model::conventions::PERL_CONVENTIONS.member_spaces.values;
        let mut filed: Vec<(super::StoredRoot, KeyExtension, Span)> =
            std::mem::take(&mut self.stored_writes).into_iter().map(|w| (w.root, w.ext, w.span)).collect();
        if !self.stored_aliases.is_empty() {
            let reassigned: std::collections::HashSet<SymbolId> =
                self.reassigning_refs.iter().filter_map(|&i| self.refs[i].resolved_symbol()).collect();
            for (w, (binding, _)) in self.key_writes.iter().zip(bindings) {
                let crate::model::file_analysis::Binding::Lexical(sym) = binding else { continue };
                if reassigned.contains(sym) {
                    continue;
                }
                let Some(root) = self.stored_aliases.get(sym) else { continue };
                let hops = root.hops.iter().cloned().chain(std::iter::once(w.key.clone())).chain(w.path.iter().cloned()).collect();
                filed.push((root.clone(), KeyExtension { hops, value: w.rhs.clone(), how: crate::model::witnesses::Lands::by_reference(w.replaces), weak: false, written_by: w.written_by.clone().map(Box::new) }, w.span));
            }
        }
        for (root, ext, span) in filed {
            self.bag.push(Witness {
                attachment: WitnessAttachment::SlotWrites { space: values, name: root.slot },
                source: WitnessSource::Builder("stored_write".into()),
                payload: WitnessPayload::SlotWrite { receiver: root.receiver, value: SlotValue::Extends(ext) },
                // Zero-width at the write: invisible to reads before it.
                span: Span { start: span.start, end: span.start },
            });
        }
    }

    pub(super) fn populate_witness_bag(&mut self) {
        use crate::model::witnesses::{
            Witness, WitnessAttachment, WitnessPayload, WitnessSource,
        };
        self.seed_arg_windows();
        self.seed_glob_aliases();
        self.join_alternates();
        self.publish_accessor_unions();
        let bindings: Vec<_> =
            self.key_writes.iter().map(|w| self.binding_of(&w.var_text, w.span.start, w.scope)).collect();
        crate::model::witnesses::emit_mutation_extension_witnesses(
            &mut self.bag,
            crate::model::conventions::PERL_CONVENTIONS.member_spaces.values,
            &self.scopes,
            &self.key_writes,
            &bindings,
            crate::model::conventions::variable_form,
            false,
        );
        // A closed alias group's writes, laid on its other members weakly.
        let aliased: Vec<_> = std::mem::take(&mut self.alias_writes);
        let (laid, laid_bindings): (Vec<_>, Vec<_>) = aliased
            .into_iter()
            .map(|(w, b)| {
                let home = self.home_of(&b, w.scope);
                (w, (b, home))
            })
            .unzip();
        crate::model::witnesses::emit_mutation_extension_witnesses(
            &mut self.bag,
            crate::model::conventions::PERL_CONVENTIONS.member_spaces.values,
            &self.scopes,
            &laid,
            &laid_bindings,
            crate::model::conventions::variable_form,
            true,
        );

        self.emit_stored_writes(&bindings);

        // Hash-key writes as slot values. A write whose owner the walk
        // stamped with a CLASS (a plugin's) seeds `Member{class, key, Holds}
        // → Edge(Expr(rhs_span))`, the slot's value as any language's member
        // write states it; `FieldValueReducer` agrees the per-write arms.
        // Every other write is filed under `SlotWrites{key}` with its
        // receiver: whose object it writes is the reader's to decide, with
        // the index.
        let mut slot_writes: Vec<(String, String, Span, Span)> = Vec::new();
        let mut unowned_writes: Vec<(String, Span, Span, WitnessAttachment)> = Vec::new();
        for r in self.refs.every() {
            if !matches!((&r.kind, r.access), (RefKind::HashKeyAccess { .. }, AccessKind::Write)) {
                continue;
            }
            let site = self.slot_write_rhs_span.get(&r.span).cloned();
            match (r.hash_key_owner(), site) {
                (Some(HashKeyOwner::Class(class)), Some(site)) => {
                    slot_writes.push((class.clone(), r.target_name.clone(), r.span, site.rhs));
                }
                (Some(HashKeyOwner::Class(_) | HashKeyOwner::Sub { .. }), _) => {}
                (_, Some(SlotWriteSite { rhs, receiver: Some(receiver) })) => {
                    unowned_writes.push((r.target_name.clone(), r.span, rhs, receiver));
                }
                _ => {}
            }
        }
        unowned_writes.extend(std::mem::take(&mut self.literal_slot_writes));
        // Every write is an arm of the slot, typed or not: the build cannot
        // tell `= shift` from `= $app->pg->db` (typed in another file), so
        // the edge is written and the read folds what it reaches.
        for (class, key, span, rhs_span) in slot_writes {
            self.bag.push(Witness {
                attachment: WitnessAttachment::holds_of(class, crate::model::conventions::PERL_CONVENTIONS.member_spaces.values, key),
                source: WitnessSource::Builder("slot_write".into()),
                payload: WitnessPayload::Edge(WitnessAttachment::Expr(rhs_span)),
                span,
            });
        }
        for (key, span, rhs_span, receiver) in std::mem::take(&mut self.setter_writes) {
            self.bag.push(Witness {
                attachment: WitnessAttachment::SlotWrites { space: crate::model::file_analysis::NamespaceId::CALLABLES, name: key },
                source: WitnessSource::Builder("setter_write".into()),
                payload: WitnessPayload::SlotWrite {
                    receiver,
                    value: crate::model::witnesses::SlotValue::Holds(WitnessAttachment::Expr(rhs_span)),
                },
                span,
            });
        }
        for (key, span, rhs_span, receiver) in unowned_writes {
            self.bag.push(Witness {
                attachment: WitnessAttachment::SlotWrites {
                    space: crate::model::conventions::PERL_CONVENTIONS.member_spaces.values,
                    name: key,
                },
                source: WitnessSource::Builder("slot_write".into()),
                payload: WitnessPayload::SlotWrite {
                    receiver,
                    value: crate::model::witnesses::SlotValue::Holds(WitnessAttachment::Expr(rhs_span)),
                },
                span,
            });
        }

        // Every way OUT of a sub is an arm on `SymbolReturnArm(sid)`.
        //
        // Explicit `return`s become arms during the walk
        // (`publish_return_arm_witnesses`). The remaining way out is the
        // FALLTHROUGH tail: Perl yields the last statement's value when
        // control reaches the end. That is an arm like any other, so it is
        // emitted as one here rather than through a second mechanism.
        let mut tail_arms: Vec<(SymbolId, TailArm)> = Vec::new();
        for scope in &self.scopes {
            if !matches!(scope.kind, ScopeKind::Sub { .. } | ScopeKind::Method { .. }) {
                continue;
            }
            let Some(arms) = self.sub_tail.get(&scope.id) else { continue };
            let Some(sym_id) = self.find_sub_symbol_for_scope(scope.id) else { continue };
            tail_arms.extend(arms.iter().map(|&arm| (sym_id, arm)));
        }
        for (sym_id, arm) in tail_arms {
            match arm {
                TailArm::Undef(span, spelling, demand) => self.push_return_undef_arm(sym_id, span, spelling, demand),
                TailArm::Value(span, demand) => self.push_return_value_arm(sym_id, span, demand),
            }
        }
    }


    /// Synthesize `Sub` symbols for AutoLoader / SelfLoader packages whose
    /// real sub definitions live in the file's `data_section` (the text after
    /// `__END__` / `__DATA__`). Those subs are loaded on demand at runtime by
    /// `AUTOLOAD`, so they are live code — but tree-sitter parks the whole
    /// region in one opaque `data_section` node, leaving them un-navigable.
    ///
    /// Gate: only packages that actually use AutoLoader/SelfLoader (via `use`
    /// or `@ISA`/`use base`/`use parent`) get this treatment, so genuine
    /// `__DATA__` payloads and trailing POD on ordinary modules synthesize
    /// nothing. This is a framework semantic (like Moo/Mojo detection), not a
    /// shape-branch: the property "package is autoload-backed" rides on the
    /// package's recorded uses/parents, and the data section is only mined when
    /// the owning package answers yes.
    ///
    /// Re-parsing the data-section text as Perl is the single-build-entry way
    /// to recover the sub shapes (rule #1: all CST traversal stays in build()).
    /// Spans are offset back to real file coordinates so goto-def lands.
    pub(super) fn synthesize_autoloader_data_subs(&mut self, tree: &Tree) {
        let Some(data) = find_data_section(tree.root_node()) else { return };

        // Which package is in effect at the data section? `__END__`/`__DATA__`
        // terminates compilation, so the owning package is whichever range
        // brackets the marker — for the typical single-package AutoLoader
        // module that's the only package in the file.
        let data_start = data.start_position();
        let owner_pkg = self
            .package_at_pos(data_start)
            .map(str::to_string)
            .or_else(|| self.current_package.clone());

        let Some(pkg) = owner_pkg else { return };
        if !self.is_autoload_backed(&pkg) {
            return;
        }

        let section_text = match data.utf8_text(self.source) {
            Ok(s) => s.to_string(),
            Err(_) => return,
        };

        let Some(sub_tree) = super::with_fragment_parser(|p| p.parse(&section_text, None)) else {
            return;
        };
        let sub_src = section_text.as_bytes();

        // tree-sitter reports re-parse positions relative to the section text;
        // map them back to file coordinates. Row N of the section is file row
        // (data_start.row + N); the section's first row continues the
        // `__END__` line, so its column carries the marker offset.
        let offset = |p: Point| -> Point {
            if p.row == 0 {
                Point { row: data_start.row, column: data_start.column + p.column }
            } else {
                Point { row: data_start.row + p.row, column: p.column }
            }
        };
        let offset_span = |s: Span| -> Span {
            Span { start: offset(s.start), end: offset(s.end) }
        };

        let prev_pkg = self.current_package.take();
        self.current_package = Some(pkg.clone());

        let mut found: Vec<Node> = Vec::new();
        collect_data_section_subs(sub_tree.root_node(), &mut found);
        for sub_node in found {
            let Some(name_node) = sub_node.field(Field::Name) else { continue };
            let Ok(name) = name_node.utf8_text(sub_src) else { continue };
            let params = extract_data_section_params(sub_node, sub_src);
            let id = self.add_symbol(
                name.to_string(),
                SymKind::Sub,
                offset_span(node_to_span(sub_node)),
                offset_span(node_to_span(name_node)),
                SymbolDetail::Sub {
                    params,
                    is_method: false,
                    doc: None,
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                    installs: None,
                    prototype: None,
                },
            );
            self.symbols.edit(id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::FALLBACK);
        }

        self.current_package = prev_pkg;
    }

    /// True when `pkg` pulls in AutoLoader or SelfLoader — either via a `use`
    /// line or by inheriting from it (`@ISA`/`use base`/`use parent`). Both
    /// reach `package_parents`; `use` lines reach `package_uses`.
    pub(super) fn is_autoload_backed(&self, pkg: &str) -> bool {
        let is_loader = |m: &str| m == "AutoLoader" || m == "SelfLoader";
        self.package_uses
            .get(pkg)
            .map_or(false, |us| us.iter().any(|m| is_loader(m)))
            || self
                .package_parents
                .get(pkg)
                .map_or(false, |ps| ps.iter().any(|p| is_loader(p)))
    }
}

/// A verb manifest by the method name each entry's slot is on: two classes
/// may each have a verb of one name.
fn by_method<'v, V: Clone + 'v>(
    verbs: impl Iterator<Item = &'v V>,
    slot: impl Fn(&V) -> &crate::build::plugin::Slot,
) -> std::collections::HashMap<String, Vec<V>> {
    let mut out: std::collections::HashMap<String, Vec<V>> = Default::default();
    for v in verbs {
        if let Some((_, name)) = slot(v).method() {
            out.entry(name.to_string()).or_default().push(v.clone());
        }
    }
    out
}
