//! A pattern that steps from a child that can repeat to a later sibling is
//! matched once per repeat, each match reading every sibling after it: a
//! list of N costs N². No query document may hold one
//! (`docs/adr/capture-vocabulary.md`, "a fact among repeated children is a
//! tag").

use std::collections::HashMap;

/// A step of a pattern.
#[derive(Debug, Default)]
struct Step {
    field: Option<String>,
    /// The kinds it may be: `_`, `"token"`, a kind, or an alternation's.
    kinds: Vec<String>,
    children: Vec<Step>,
    /// A `.` stands right before it, or right after it.
    held: [bool; 2],
}

fn tokens(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ';' => while chars.next_if(|&c| c != '\n').is_some() {},
            '"' => {
                let mut s = String::from('"');
                while let Some(c) = chars.next() {
                    s.push(c);
                    match c {
                        '\\' => s.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
                out.push(s);
            }
            '(' | ')' | '[' | ']' => out.push(c.to_string()),
            c if c.is_whitespace() => {}
            c => {
                let mut s = String::from(c);
                while let Some(c) = chars.next_if(|&c| !c.is_whitespace() && !"()[]\";".contains(c)) {
                    s.push(c);
                }
                out.push(s);
            }
        }
    }
    out
}

/// The steps up to the closer, which it takes. Captures, quantifiers,
/// negated fields and predicates say nothing of the shape.
fn steps(tokens: &mut impl Iterator<Item = String>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    let mut held = false;
    let mut field: Option<String> = None;
    while let Some(t) = tokens.next() {
        let mut step = match t.as_str() {
            ")" | "]" => break,
            "." => {
                if let Some(last) = out.last_mut() {
                    last.held[1] = true;
                }
                held = true;
                continue;
            }
            "(" => {
                let mut inner = steps(tokens);
                let named = inner.first().is_some_and(|s| s.children.is_empty() && s.field.is_none() && s.kinds.len() == 1);
                match inner.first() {
                    Some(s) if named && s.kinds[0].starts_with('#') => continue,
                    None => continue,
                    _ if named && inner[0].held == [false; 2] || named && inner[0].held == [false, true] => {
                        let head = inner.remove(0);
                        Step { kinds: head.kinds, children: inner, ..Step::default() }
                    }
                    // `((a) (#eq? …))`: the node it groups.
                    _ => inner.remove(0),
                }
            }
            "[" => {
                let arms = steps(tokens);
                let kinds = arms.iter().flat_map(|a| a.kinds.iter().cloned()).collect();
                Step { kinds, children: arms, ..Step::default() }
            }
            t if t.starts_with(['@', '!', '+', '*', '?']) => continue,
            t if t.ends_with(':') => {
                field = Some(t.trim_end_matches(':').to_string());
                continue;
            }
            t => Step { kinds: vec![t.to_string()], ..Step::default() },
        };
        step.field = field.take();
        step.held[0] = std::mem::take(&mut held);
        out.push(step);
    }
    out
}

/// Whether a grammar lets a kind hold several children under a field, or
/// under none.
struct Repeats(HashMap<String, (bool, HashMap<String, bool>)>);

impl Repeats {
    fn read(node_types: &str) -> Repeats {
        let nodes: Vec<serde_json::Value> = serde_json::from_str(node_types).unwrap();
        let multiple = |v: &serde_json::Value| v["multiple"].as_bool().unwrap_or(false);
        Repeats(
            nodes
                .iter()
                .filter_map(|n| {
                    let fields = n["fields"].as_object().into_iter().flatten().map(|(f, v)| (f.clone(), multiple(v))).collect();
                    Some((n["type"].as_str()?.to_string(), (multiple(&n["children"]), fields)))
                })
                .collect(),
        )
    }

    fn can(&self, parent: &str, step: &Step) -> bool {
        if step.kinds.iter().all(|k| k.starts_with('"')) {
            return false;
        }
        let Some((children, fields)) = self.0.get(parent) else { return true };
        step.field.as_ref().map_or(*children, |f| fields.get(f).copied().unwrap_or(true))
    }
}

/// Every `parent step` whose step may match many children of `parent` and
/// is followed by another, neither pinned to its place by a `.`.
fn paired_repeats(source: &str, grammar: &Repeats) -> Vec<String> {
    fn walk(step: &Step, grammar: &Repeats, out: &mut Vec<String>) {
        if let [parent] = step.kinds.as_slice() {
            for (i, s) in step.children.iter().enumerate() {
                if s.held == [false; 2] && i + 1 < step.children.len() && grammar.can(parent, s) {
                    out.push(format!("{parent} {}", s.kinds.join("|")));
                }
            }
        }
        step.children.iter().for_each(|c| walk(c, grammar, out));
    }
    let mut out = Vec::new();
    steps(&mut tokens(source).into_iter()).iter().for_each(|s| walk(s, grammar, &mut out));
    out.sort();
    out.dedup();
    out
}

#[test]
fn a_repeated_child_before_a_later_sibling_is_named() {
    let grammar = Repeats::read(tree_sitter_python::NODE_TYPES);
    let named = |source: &str| paired_repeats(source, &grammar);
    assert_eq!(
        named("((decorated_definition (decorator (identifier) @d) definition: (class_definition)) (#eq? @d \"x\"))"),
        ["decorated_definition decorator"]
    );
    assert_eq!(named("(parameters [(identifier) (list_splat_pattern)] @p (positional_separator))"), ["parameters identifier|list_splat_pattern"]);
    // The first child alone, the last step, and a field that holds one.
    assert!(named("(argument_list . (identifier) @a (identifier) @b)").is_empty());
    assert!(named("(decorated_definition (decorator) @d)").is_empty());
    assert!(named("(assignment left: (identifier) right: (_))").is_empty());
}

#[test]
fn no_document_pairs_a_repeated_child_with_a_later_sibling() {
    const ONE: &str = "the grammar writes one of these; its list of children says `multiple` for the other kinds in it";
    const MODIFIER: &str = "a declaration's modifiers and attributes: each is written by hand and most cannot repeat";
    let allow: &[(&str, &str, &str)] = &[
        ("cmake", "normal_command identifier", ONE),
        ("cpp", "declaration attribute_declaration|attribute_specifier", MODIFIER),
        ("cpp", "declaration storage_class_specifier", MODIFIER),
        ("cpp", "field_declaration attribute_declaration|attribute_specifier", MODIFIER),
        ("cpp", "field_declaration storage_class_specifier", MODIFIER),
        ("cpp", "function_definition attribute_declaration|attribute_specifier", MODIFIER),
        ("cpp", "function_definition storage_class_specifier", MODIFIER),
        ("perl", "elsif _", ONE),
        ("perl", "for_statement _", ONE),
        ("php", "class_declaration abstract_modifier", MODIFIER),
        ("php", "class_declaration readonly_modifier", MODIFIER),
        ("php", "const_declaration visibility_modifier", MODIFIER),
        ("php", "method_declaration abstract_modifier", MODIFIER),
        ("php", "method_declaration static_modifier", MODIFIER),
        ("php", "method_declaration visibility_modifier", MODIFIER),
        ("php", "namespace_use_declaration namespace_name", ONE),
        ("php", "property_declaration readonly_modifier", MODIFIER),
        ("php", "property_declaration static_modifier", MODIFIER),
        ("php", "property_declaration visibility_modifier", MODIFIER),
        ("python", "relative_import import_prefix", ONE),
    ];
    let documents = [
        ("cmake", include_str!("../../queries/cmake/skeleton.scm"), tree_sitter_cmake::NODE_TYPES),
        ("cpp", include_str!("../../queries/cpp/skeleton.scm"), tree_sitter_cpp::NODE_TYPES),
        ("perl", include_str!("../../queries/perl/skeleton.scm"), ts_parser_perl::NODE_TYPES),
        ("perl", include_str!("../../queries/perl/ctl.scm"), ts_parser_perl::NODE_TYPES),
        ("perl", include_str!("../../queries/perl/flow.scm"), ts_parser_perl::NODE_TYPES),
        ("perl", include_str!("../../queries/perl/syntax-docs.scm"), ts_parser_perl::NODE_TYPES),
        ("php", include_str!("../../queries/php/composer-classmap.scm"), tree_sitter_php::PHP_NODE_TYPES),
        ("php", include_str!("../../queries/php/skeleton.scm"), tree_sitter_php::PHP_NODE_TYPES),
        ("python", include_str!("../../queries/python/skeleton.scm"), tree_sitter_python::NODE_TYPES),
        ("r", include_str!("../../queries/r/skeleton.scm"), tree_sitter_r::NODE_TYPES),
    ];
    let mut seen: Vec<(String, String)> = Vec::new();
    for (lang, source, node_types) in documents {
        let found = paired_repeats(source, &Repeats::read(node_types));
        seen.extend(found.into_iter().map(|f| (lang.to_string(), f)));
    }
    let perl = Repeats::read(ts_parser_perl::NODE_TYPES);
    for plugin in crate::build::plugin::default_plugin_registry().all() {
        for spec in plugin.patterns().iter().filter(|s| s.language == "perl") {
            seen.extend(paired_repeats(&spec.query, &perl).into_iter().map(|f| (format!("plugin {}", plugin.id()), f)));
        }
    }
    let listed = |lang: &str, found: &str| allow.iter().any(|(l, f, _)| (*l, *f) == (lang, found));
    let new: Vec<_> = seen.iter().filter(|(l, f)| !listed(l, f)).collect();
    assert!(
        new.is_empty(),
        "{new:#?}\nEach of these pairs a child that can repeat with a later sibling, so a list of N costs N². \
         Say the fact in a pattern of its own and ask for it with #tagged?, or pin the step with `.`."
    );
    let gone: Vec<_> = allow.iter().filter(|(l, f, _)| !seen.iter().any(|(sl, sf)| (sl.as_str(), sf.as_str()) == (*l, *f))).collect();
    assert!(gone.is_empty(), "no document holds these any more; drop them: {gone:#?}");
}
