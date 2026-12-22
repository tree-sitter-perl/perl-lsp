//! The plugin API's tripwire: every serde type in `plugin/mod.rs` is what a
//! plugin reads (a hook context) or writes (an emission, a manifest entry).
//! A change to any of them fails here until `api_surface.snap` is updated,
//! and the update is where `PLUGIN_API` gets decided: bump it when an old
//! plugin would read or write the new shape wrongly without an error.

use super::PLUGIN_API;

const SOURCE: &str = include_str!("mod.rs");
const SNAPSHOT_PATH: &str = "src/build/plugin/api_surface.snap";

/// The `pub struct` / `pub enum` items under a serde derive, comments and
/// blank lines dropped, so only a shape change moves the text.
fn api_surface() -> String {
    let lines: Vec<&str> = SOURCE.lines().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let starts_item = line.starts_with("pub struct ") || line.starts_with("pub enum ");
        if starts_item && serde_derived(&lines[..i]) {
            let mut j = i;
            loop {
                let l = lines[j].trim();
                if !l.is_empty() && !l.starts_with("//") {
                    out.push_str(l);
                    out.push('\n');
                }
                if lines[j] == "}" || (j == i && line.ends_with(';')) {
                    break;
                }
                j += 1;
            }
            out.push('\n');
            i = j;
        }
        i += 1;
    }
    out
}

/// Whether the attribute run just above an item derives a serde trait.
fn serde_derived(above: &[&str]) -> bool {
    above
        .iter()
        .rev()
        .take_while(|l| l.starts_with("#[") || l.starts_with("///"))
        .any(|l| l.starts_with("#[derive(") && (l.contains("Serialize") || l.contains("Deserialize")))
}

fn rendered() -> String {
    format!("PLUGIN_API {PLUGIN_API}\n\n{}", api_surface())
}

#[test]
fn plugin_api_surface_matches_its_snapshot() {
    let now = rendered();
    if std::env::var_os("PERL_LSP_UPDATE_API_SURFACE").is_some() {
        std::fs::write(SNAPSHOT_PATH, &now).unwrap();
        return;
    }
    let snap = std::fs::read_to_string(SNAPSHOT_PATH).unwrap_or_default();
    assert!(
        snap == now,
        "the plugin API surface changed (types in src/build/plugin/mod.rs). Decide whether an old \
         plugin would now be quietly wrong; if so bump PLUGIN_API and note it in \
         docs/PLUGIN_AUTHORING.md § API versions. Then rerun with PERL_LSP_UPDATE_API_SURFACE=1 \
         to record the new snapshot."
    );
}

#[test]
fn every_bundled_plugin_declares_this_api() {
    for (id, src) in super::rhai_host::bundled_sources() {
        assert!(
            src.lines().any(|l| l.trim() == format!("fn api() {{ {PLUGIN_API} }}")),
            "bundled plugin `{id}` must declare `fn api() {{ {PLUGIN_API} }}`"
        );
    }
}

#[test]
fn a_plugin_for_another_api_is_refused() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let src = format!("fn id() {{ \"later\" }}\nfn api() {{ {} }}\nfn triggers() {{ [] }}\n", PLUGIN_API + 1);
    let err = super::rhai_host::RhaiPlugin::from_source(&src, engine).err().expect("refused");
    assert!(err.contains("plugin API"), "{err}");
}

#[test]
fn a_plugin_without_api_reads_as_version_one() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let loaded = super::rhai_host::RhaiPlugin::from_source("fn id() { \"old\" }\nfn language() { \"perl\" }\nfn triggers() { [] }\n", engine);
    assert_eq!(loaded.is_ok(), PLUGIN_API == 1);
}

#[test]
fn a_refused_plugin_is_kept_by_the_registry() {
    let dir = std::env::temp_dir().join(format!("perl-lsp-api-refuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("later.rhai"), format!("fn id() {{ \"later\" }}\nfn api() {{ {} }}\nfn triggers() {{ [] }}\n", PLUGIN_API + 1)).unwrap();
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let (loaded, refused) = super::rhai_host::load_plugin_dir(&dir, crate::model::conventions::PERL_LANGUAGE, engine);
    std::fs::remove_dir_all(&dir).ok();
    assert!(loaded.is_empty());
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("later.rhai") && refused[0].contains("plugin API"), "{refused:?}");
}

/// Loading a directory holding one plugin with this `language()` line for a
/// Perl server.
fn loaded_with_language_line(name: &str, line: &str) -> (usize, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("perl-lsp-language-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("p.rhai"),
        format!("fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\n{line}\nfn triggers() {{ [] }}\n"),
    )
    .unwrap();
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let (loaded, refused) =
        super::rhai_host::load_plugin_dir(&dir, crate::model::conventions::PERL_LANGUAGE, engine);
    std::fs::remove_dir_all(&dir).ok();
    (loaded.len(), refused)
}

#[test]
fn a_plugin_says_its_language_or_is_refused() {
    assert_eq!(loaded_with_language_line("perl", "fn language() { \"perl\" }"), (1, vec![]));

    let (loaded, refused) = loaded_with_language_line("none", "");
    assert_eq!(loaded, 0);
    assert!(refused[0].contains("fn language()"), "{refused:?}");

    let (loaded, refused) = loaded_with_language_line("typo", "fn language() { \"Perl\" }");
    assert_eq!(loaded, 0);
    assert!(refused[0].contains("for language `Perl`"), "{refused:?}");
}

/// Another language's plugin is neither loaded nor complained about.
#[cfg(feature = "cpp")]
#[test]
fn a_plugin_for_another_served_language_is_left_out() {
    assert_eq!(loaded_with_language_line("cpp", "fn language() { \"cpp\" }"), (0, vec![]));
}

#[test]
fn patterns_are_only_for_perl_plugins() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let src = format!(
        "fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"cpp\" }}\nfn triggers() {{ [] }}\n\
         fn patterns() {{ [ #{{ name: \"n\", query: \"(identifier) @i\" }} ] }}\n"
    );
    let err = super::rhai_host::RhaiPlugin::from_source(&src, engine).err().expect("refused");
    assert!(err.contains("`patterns`"), "{err}");
}

/// Loading a plugin whose `patterns()` is `patterns`.
fn with_patterns(patterns: &str) -> Result<super::rhai_host::RhaiPlugin, String> {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    super::rhai_host::RhaiPlugin::from_source(
        &format!(
            "fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"perl\" }}\n\
             fn triggers() {{ [] }}\nfn patterns() {{ {patterns} }}\n"
        ),
        engine,
    )
}

#[test]
fn a_misspelt_projection_refuses_the_plugin() {
    let pattern = |view: &str| {
        format!("[ #{{ name: \"n\", query: \"(scalar) @s\", projections: #{{ s: [\"{view}\"] }} }} ]")
    };
    assert!(with_patterns(&pattern("content_span")).is_ok());
    let err = with_patterns(&pattern("contentspan")).err().expect("refused");
    assert!(err.contains("patterns() entry 1") && err.contains("contentspan"), "{err}");
}

#[test]
fn an_unknown_manifest_key_refuses_the_plugin() {
    let err = with_patterns(
        "[ #{ name: \"n\", query: \"(scalar) @s\" }, #{ name: \"m\", query: \"(scalar) @s\", projction: #{} } ]",
    )
    .err()
    .expect("refused");
    assert!(err.contains("patterns() entry 2") && err.contains("`projction`"), "{err}");
    // One inside an entry's own maps is named by its path.
    let err = with_patterns(
        "[ #{ name: \"n\", query: \"(scalar) @s\", bind_args: #{ of: \"s\", names: #{}, nmaes: #{} } } ]",
    )
    .err()
    .expect("refused");
    assert!(err.contains("nmaes"), "{err}");
}

/// An emission is decoded by the same door: a model type nested in it is
/// covered with no attribute of its own.
#[test]
fn an_unknown_emission_key_is_refused() {
    let emission = |extra: &str| {
        let engine = super::rhai_host::make_engine();
        let value: rhai::Dynamic = engine
            .eval(&format!(
                "#{{ Diagnostic: #{{ message: \"m\", code: \"c\", span: #{{ \
                 start: #{{ row: 0, column: 0 }}, end: #{{ row: 0, column: 1{extra} }} }} }} }}"
            ))
            .expect("evaluates");
        super::rhai_host::decode::<super::EmitAction>(&value)
    };
    assert!(emission("").is_ok());
    let err = emission(", colum: 2").err().expect("refused");
    assert!(err.contains("colum"), "{err}");
}

/// `decode` is what refuses an unknown key, so nothing reads a script's value
/// around it.
#[test]
fn script_values_are_read_through_decode() {
    let host = include_str!("rhai_host.rs");
    assert!(!host.contains("from_dynamic"), "read a script's value with `decode`");
}

#[test]
fn a_manifest_that_fails_refuses_the_plugin() {
    let err = with_patterns("no_such_fn()").err().expect("refused");
    assert!(err.contains("patterns()"), "{err}");
}

#[test]
fn a_diagnostic_takes_only_a_known_severity() {
    let emission = |severity: &str| {
        serde_json::from_value::<super::EmitAction>(serde_json::json!({ "Diagnostic": {
            "message": "m", "code": "c", "severity": severity,
            "span": { "start": { "row": 0, "column": 0 }, "end": { "row": 0, "column": 1 } },
        }}))
    };
    for known in ["error", "warning", "info", "hint"] {
        assert!(emission(known).is_ok(), "{known}");
    }
    assert!(emission("warn").is_err());
}

/// Every bundled plugin reads whole: a refused one drops its framework from
/// every file with nothing but a log line to show for it.
#[test]
fn every_bundled_plugin_loads() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    for (id, src) in super::rhai_host::bundled_sources() {
        if let Err(why) = super::rhai_host::RhaiPlugin::from_source(src, engine.clone()) {
            panic!("bundled plugin `{id}`: {why}");
        }
    }
}

#[test]
fn a_capture_the_query_lacks_refuses_the_plugin() {
    let pattern = |rest: &str| {
        with_patterns(&format!(
            "[ #{{ name: \"n\", query: \"(function_call_expression function: (_) @f arguments: (_) @args) ; @gone\"{rest} }} ]"
        ))
    };
    let bind = |of: &str| format!(", bind_args: #{{ of: \"{of}\", names: #{{ one: #{{ from_start: 0 }} }} }}");
    assert!(pattern(&format!("{}, receiver: \"f\", projections: #{{ one: [\"str\"], f: [\"str\"] }}", bind("args"))).is_ok());
    for (rest, name) in [
        (bind("arg"), "@arg`"),
        (", receiver: \"gone\"".to_string(), "@gone`"),
        (format!("{}, projections: #{{ onee: [\"str\"] }}", bind("args")), "@onee`"),
    ] {
        let err = pattern(&rest).err().expect("refused");
        assert!(err.contains(name), "{err}");
    }
}

/// The names are read off the source, so they are the compiled query's.
#[test]
fn query_captures_are_the_compiled_querys() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let language: tree_sitter::Language = ts_parser_perl::LANGUAGE.into();
    let mut specs = 0;
    for (id, src) in super::rhai_host::bundled_sources() {
        use super::FrameworkPlugin;
        let Ok(plugin) = super::rhai_host::RhaiPlugin::from_source(src, engine.clone()) else { continue };
        for spec in plugin.patterns() {
            let query = tree_sitter::Query::new(&language, &spec.query).unwrap();
            let read: std::collections::BTreeSet<&str> = super::query_captures(&spec.query).into_iter().collect();
            assert_eq!(read, query.capture_names().iter().copied().collect(), "{id} {}", spec.name);
            specs += 1;
        }
    }
    assert!(specs > 10);
    assert_eq!(super::query_captures(r#"(a "x@y\"@z" @b.c (#eq? @b.c "@d")) ; @e"#), ["b.c", "b.c"]);
}

#[test]
fn a_place_at_no_argument_refuses_the_plugin() {
    let load = |target: &str, place: &str| {
        let engine = std::sync::Arc::new(super::rhai_host::make_engine());
        super::rhai_host::RhaiPlugin::from_source(
            &format!(
                "fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"perl\" }}\nfn triggers() {{ [] }}\n\
                 fn input_keys() {{ [ #{{ slot: #{{ target: {target}, place: {place} }}, keys: [] }} ] }}\n"
            ),
            engine,
        )
    };
    let method = "#{ Method: #{ class: \"C\", name: \"m\" } }";
    let sub = "#{ Sub: #{ \"package\": \"C\", name: \"m\" } }";
    assert!(load(method, "#{ any: true }").is_ok());
    assert!(load(sub, "#{ names_after: 1 }").is_ok());
    assert!(load(sub, "#{ any: false }").err().expect("refused").contains("any: false"));
    assert!(load(method, "#{ names_after: 1 }").err().expect("refused").contains("names_after"));
}

/// Every hook the host calls is one language's: a new one is listed, or a
/// plugin for another language could define it and wait for ever.
#[test]
fn every_hook_says_who_runs_it() {
    let host = include_str!("rhai_host.rs");
    let host = &host[..host.find("\nmod tests {").expect("the unit tests close the file")];
    let called: std::collections::BTreeSet<&str> = host
        .split("&id, \"")
        .skip(1)
        .chain(host.split("n == \"").skip(1))
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(called.len() > 20, "{called:?}");
    for hook in called {
        let perl = super::rhai_host::hook_runs_for(hook, "perl");
        let pack = super::rhai_host::hook_runs_for(hook, "cpp");
        assert!(perl != pack, "`{hook}` runs for perl: {perl}, for a pack: {pack}");
    }
}

/// A verb's rule holds on a receiver of a class, so its slot is a method's.
#[test]
fn a_verb_slot_names_a_method() {
    let load = |family: &str, target: &str, place: &str| {
        let slot = format!("#{{ target: {target}, place: {place} }}");
        let entry = match family {
            "dispatch_verbs" => format!("#{{ slot: {slot}, owner: \"C\" }}"),
            "load_verbs" => format!("#{{ slot: {slot} }}"),
            _ => slot,
        };
        let engine = std::sync::Arc::new(super::rhai_host::make_engine());
        super::rhai_host::RhaiPlugin::from_source(
            &format!(
                "fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"perl\" }}\n\
                 fn triggers() {{ [] }}\nfn {family}() {{ [ {entry} ] }}\n"
            ),
            engine,
        )
    };
    let first = "#{ from_start: 0 }";
    for family in ["dispatch_verbs", "load_verbs", "column_keyed_verbs"] {
        assert!(load(family, "#{ Method: #{ class: \"C\", name: \"m\" } }", first).is_ok(), "{family}");
        let err = load(family, "#{ Sub: #{ name: \"m\" } }", first).err().expect("refused");
        assert!(err.contains(family), "{err}");
    }
    assert!(load("column_keyed_verbs", "#{ Method: #{ class: \"C\", name: \"m\" } }", "#{ any: true }").is_err());
}
