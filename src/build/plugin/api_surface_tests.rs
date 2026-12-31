//! The plugin API's tripwire: every type in `plugin/mod.rs` that is under
//! serde or registered with the script engine is what a plugin reads (a hook
//! context) or writes (an emission, a manifest entry),
//! and so is every model type one of them holds. A change to any of them fails
//! here until `api_surface.snap` is updated, and the update is where
//! `PLUGIN_API` gets decided: bump it when an old plugin would read or write
//! the new shape wrongly without an error.

use super::PLUGIN_API;

const SOURCE: &str = include_str!("mod.rs");
const HOST: &str = include_str!("rhai_host.rs");
const SNAPSHOT_PATH: &str = "src/build/plugin/api_surface.snap";

/// The `pub struct` / `pub enum` items of `source` a script can hold, being
/// under a serde derive or registered with the engine, by name: serde's own
/// attributes and the body, comments and blank lines dropped, so only a shape
/// change moves the text.
fn script_items(source: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(rest) = line.strip_prefix("pub struct ").or_else(|| line.strip_prefix("pub enum ")) else { continue };
        let above: Vec<&str> =
            lines[..i].iter().rev().copied().take_while(|l| l.starts_with("#[") || l.starts_with("///")).collect();
        let name = rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
        let registered = HOST.contains(&format!("register_type_with_name::<{name}>"));
        if !registered && !above.iter().any(|l| l.starts_with("#[derive(") && (l.contains("Serialize") || l.contains("Deserialize"))) {
            continue;
        }
        let mut text: String = above.iter().rev().filter(|l| l.starts_with("#[serde(")).map(|l| format!("{l}\n")).collect();
        for (j, l) in lines.iter().enumerate().skip(i) {
            let l_trimmed = l.trim();
            if !l_trimmed.is_empty() && !l_trimmed.starts_with("//") {
                text.push_str(l_trimmed);
                text.push('\n');
            }
            if *l == "}" || (j == i && (l.ends_with(';') || l.ends_with('}'))) {
                break;
            }
        }
        out.push((name.to_string(), text));
    }
    out
}

/// What the methods of `FrameworkPlugin` say they take and return, a line each.
fn hook_signatures() -> String {
    let hooks = SOURCE.split_once("pub trait FrameworkPlugin").expect("the trait").1;
    let hooks = hooks.split_once("\n}\n").expect("its end").0;
    hooks.lines().filter(|l| l.starts_with("    fn ")).map(|l| format!("{l}\n")).collect()
}

/// The API's own types in written order, then every model type they or the
/// hooks' signatures reach, by name. Two model files may each declare a type of one name: the holder means
/// its own file's.
fn api_surface() -> String {
    let own = script_items(SOURCE);
    let model: Vec<(String, String, String)> = model_sources()
        .into_iter()
        .flat_map(|(file, source)| script_items(&source).into_iter().map(move |(name, text)| (file.clone(), name, text)))
        .collect();
    let mut reached = std::collections::BTreeMap::new();
    let hooks = hook_signatures();
    let mut open: Vec<(&str, &str)> = own.iter().map(|(_, text)| ("", text.as_str())).chain([("", hooks.as_str())]).collect();
    while let Some((holder, text)) = open.pop() {
        // A line opens with the field or variant it declares; the types follow.
        let types = text.lines().flat_map(|l| {
            let mut words = l.trim_start_matches("pub ").split(|c: char| !(c.is_alphanumeric() || c == '_'));
            words.next();
            words
        });
        for word in types {
            if own.iter().any(|(name, _)| name == word) {
                continue;
            }
            let named: Vec<_> = model.iter().filter(|(_, name, _)| name == word).collect();
            let meant = named.iter().find(|(file, ..)| file == holder).or(named.first());
            let Some((file, name, item)) = meant else { continue };
            assert!(file == holder || named.len() == 1, "`{word}` is a type of several model files, none of them {holder:?}'s");
            if reached.insert((name.as_str(), file.as_str()), item.as_str()).is_none() {
                open.push((file, item));
            }
        }
    }
    let own = own.iter().map(|(_, text)| text.as_str());
    own.chain(reached.into_values()).map(|text| format!("{text}\n")).collect()
}

/// Every file of the model layer, its path and its text.
fn model_sources() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("the model layer is there").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push((path.display().to_string(), std::fs::read_to_string(&path).expect("readable source")));
            }
        }
    }
    let mut out = Vec::new();
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/model"), &mut out);
    out
}

fn rendered() -> String {
    let hooks = super::rhai_host::PERL_HOOKS.join("\n");
    let pack = super::rhai_host::PACK_HOOK;
    format!("PLUGIN_API {PLUGIN_API}\n\nhooks\n{hooks}\n{pack}\n\n{}", api_surface())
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
        "the plugin API surface changed (types in src/build/plugin/mod.rs, or a model type they hold). Decide whether an old \
         plugin would now be quietly wrong; if so bump PLUGIN_API and note it in \
         docs/PLUGIN_AUTHORING.md § API versions. A hook that is gone goes in `GONE_HOOKS`. Then rerun with PERL_LSP_UPDATE_API_SURFACE=1 \
         to record the new snapshot."
    );
}

/// Words a plugin writes that live in the model are in the snapshot.
#[test]
fn the_surface_opens_the_model_types_it_holds() {
    let now = api_surface();
    for word in ["FromStart(u32)", "pub enum LintSeverity", "pub enum BridgedMatch", "pub enum HandlerOwner"] {
        assert!(now.contains(word), "{word}");
    }
    // A parameter's `Invocant`, not the one a method call's receiver is.
    assert!(now.contains("pub enum Invocant {\n#[default]\nNo,\nStated,\nGuessed,\n}"));
}

#[test]
fn every_bundled_plugin_declares_this_api() {
    for (id, src) in super::rhai_host::bundled_sources() {
        assert!(
            src.lines().any(|l| l.trim() == format!("fn api() {{ {PLUGIN_API} }}")),
            "bundled plugin `{id}` must declare `fn api() {{ {PLUGIN_API} }}`"
        );
    }
    let generator = include_str!("../../../perl-gen/lib/App/PerlLSP/PluginGen/ImportBase.pm");
    assert!(generator.contains(&format!("fn api() {{ {PLUGIN_API} }}")), "perl-gen writes plugins for another API");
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

fn plugin_source(manifests: &str) -> String {
    format!(
        "fn id() {{ \"p\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"perl\" }}\n\
         fn triggers() {{ [] }}\n{manifests}\n"
    )
}

/// Loading a plugin that declares `manifests`.
fn with_manifests(manifests: &str) -> Result<super::rhai_host::RhaiPlugin, String> {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    super::rhai_host::RhaiPlugin::from_source(&plugin_source(manifests), engine)
}

/// Loading a plugin whose `patterns()` is `patterns`.
fn with_patterns(patterns: &str) -> Result<super::rhai_host::RhaiPlugin, String> {
    with_manifests(&format!("fn patterns() {{ {patterns} }}"))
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

/// A refusal is read by whoever is writing the plugin: which hook, which
/// entry, which key, and what is wrong with it.
#[test]
fn a_refusal_names_the_entry_and_the_key() {
    let refusal = |manifests: &str| with_manifests(manifests).err().expect("refused");
    let on = |rest: &str| format!("#{{ target: #{{ Method: #{{ class: \"A\", name: \"m\" }} }}, reason: \"r\", {rest} }}");
    assert_eq!(
        refusal(&format!("fn overrides() {{ [ {}, {} ] }}", on("returns: \"A->new\""), on("returns: \"A->new(\""))),
        "plugin `p` overrides() entry 2: `returns`: `A->new(` is not Perl code",
    );
    assert_eq!(
        refusal("fn param_types() { [ #{ class: \"A\", method: \"m\", param: 0, type: \"A->new\" } ] }"),
        "plugin `p` param_types() entry 1: `param`: expected SlotPlace, got i64",
    );
    assert_eq!(
        refusal("fn framework_mode_makers() { [ #{ \"module\": \"A\" } ] }"),
        "plugin `p` framework_mode_makers() entry 1: missing field `flavor`",
    );
    assert_eq!(
        refusal("fn rails() { [ #{ name: \"hub\", reached_from: [] } ] }"),
        "plugin `p` rails(): no class reaches `hub`: list the classes in `reached_from`",
    );
}

/// A script's own helpers may have any name, so only a list can tell a
/// function core used to call from one of them.
#[test]
fn a_function_the_api_dropped_refuses_the_plugin() {
    let refusal = |function: &str| with_manifests(&format!("fn {function}() {{ [] }}")).err();
    assert_eq!(
        refusal("fluent_verbs").as_deref(),
        Some("plugin `p` defines `fluent_verbs()`, which the plugin API no longer has: \
              say it in `overrides()`: `returns: \"$_[0]\"` for each method"),
    );
    assert_eq!(
        refusal("app_surface_consumers").as_deref(),
        Some("plugin `p` defines `app_surface_consumers()`, which the plugin API no longer has: \
              name the place and the classes that look there in `rails()`"),
    );
    assert_eq!(refusal("my_verbs"), None);
}

/// A stub says what core reads of one today, and nothing it would drop.
#[test]
fn a_stub_that_says_more_refuses_the_plugin() {
    let refusal = |text: &str| with_manifests(&format!("fn stubs() {{ [`{text}`] }}")).err().expect("refused");
    assert_eq!(refusal("sub a($);"), "plugin `p` stubs() entry 1: `sub a($);` is in no package");
    assert_eq!(refusal("package A; sub a;"), "plugin `p` stubs() entry 1: `sub a;` states no prototype");
    assert_eq!(
        refusal("package A; sub a($) { 1 }"),
        "plugin `p` stubs() entry 1: a stub holds `package NAME;` and `sub NAME(PROTOTYPE);`, not `sub a($) { 1 }`",
    );
    assert_eq!(refusal("package A;"), "plugin `p` stubs() entry 1: a stub declares no sub");
}

/// A config goes to one parameter of a method, or nowhere.
#[test]
fn a_config_that_goes_to_no_parameter_refuses_the_plugin() {
    let load = |target: &str, place: &str| {
        let slot = |target: &str, place: &str| format!("#{{ target: {target}, place: {place} }}");
        let named = slot("#{ Method: #{ class: \"App\", name: \"plugin\" } }", "#{ from_start: 0 }");
        with_manifests(&format!("fn load_verbs() {{ [#{{ slot: {named}, config_to: {} }}] }}", slot(target, place)))
    };
    let register = "#{ Method: #{ class: \"Plugin\", name: \"register\" } }";
    assert!(load(register, "#{ from_start: 1 }").is_ok());
    for (target, place) in [(register, "#{ any: true }"), (register, "#{ from_end: 0 }"), ("#{ Sub: #{ name: \"register\" } }", "#{ from_start: 1 }")] {
        let refusal = load(target, place).err().expect("refused");
        assert!(refusal.starts_with("plugin `p` load_verbs(): a config goes to a `Method`'s parameter"), "{refusal}");
    }
}

/// A row that could name no class, or whose parents no one could read.
#[test]
fn a_class_row_that_cannot_hold_refuses_the_plugin() {
    let row = |at: &str, rest: &str| with_manifests(&format!("fn class_names() {{ [#{{ at: {at}{rest} }}] }}")).err();
    let call = |target: &str, place: &str| format!("#{{ \"call\": #{{ target: {target}, place: {place} }} }}");
    let with = "#{ Sub: #{ \"package\": \"Moo\", name: \"with\" } }";
    let load = "#{ Method: #{ class: \"Schema\", name: \"load\" } }";
    for (at, rest, why) in [
        (call(with, "#{ any: true }"), ", inherits: \"adds\"", None),
        (call(load, "#{ from_start: 0 }"), ", inherits: \"no\"", None),
        ("#{ import_list: #{ \"module\": \"Mojo::Base\" } }".into(), ", inherits: \"adds\"", None),
        (call(with, "#{ any: true }"), "", Some("missing field `inherits`")),
        (call(with, "#{ any: true }"), ", inherits: true", Some("inherits")),
        (call(with, "#{ any: false }"), ", inherits: \"adds\"", Some("`any: false` names no argument")),
        (call(with, "#{ names_after: 1 }"), ", inherits: \"adds\"", Some("no name is a class")),
        (call("#{ Sub: #{ name: \"with\" } }", "#{ any: true }"), ", inherits: \"adds\"", Some("needs its `package`")),
        (call(load, "#{ from_start: 0 }"), ", inherits: \"adds\"", Some("are for an import list or a `Sub`")),
    ] {
        let refusal = row(&at, rest);
        match why {
            None => assert_eq!(refusal, None, "{at}{rest}"),
            Some(why) => {
                let refusal = refusal.expect("refused");
                assert!(refusal.starts_with("plugin `p` class_names() entry 1: ") && refusal.contains(why), "{refusal}");
            }
        }
    }
}

/// A pattern the grammar cannot match matches nothing, in silence.
#[test]
fn a_pattern_that_does_not_compile_refuses_a_projects_plugin() {
    let dir = std::env::temp_dir().join(format!("perl-lsp-pattern-refuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = plugin_source("fn patterns() { [ #{ name: \"find\", query: \"(no_such_node) @x\" } ] }");
    std::fs::write(dir.join("p.rhai"), source).unwrap();
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    let (loaded, refused) = super::rhai_host::load_plugin_dir(&dir, crate::model::conventions::PERL_LANGUAGE, engine);
    std::fs::remove_dir_all(&dir).ok();
    assert!(loaded.is_empty());
    assert!(refused[0].contains("plugin `p` pattern `find`: ") && refused[0].contains("no_such_node"), "{refused:?}");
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

/// The corpus's own plugins read whole too. A refused one shows up as
/// thousands of false warnings in the next measurement.
#[test]
fn every_house_plugin_loads() {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    for src in [
        include_str!("../../../corpus/house/Conch/db-helpers.rhai"),
        include_str!("../../../corpus/house/FHEM/fhem-globals.rhai"),
        include_str!("../../../corpus/house/openfoodfacts/productopener-config.rhai"),
    ] {
        if let Err(why) = super::rhai_host::RhaiPlugin::from_source(src, engine.clone()) {
            panic!("{why}");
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

/// An `@` in a string or a comment names no capture.
#[test]
fn query_captures_are_the_names_outside_strings_and_comments() {
    let captures = super::query_captures;
    assert_eq!(captures("(call function: (_) @fn.name) @call"), ["fn.name", "call"]);
    assert_eq!(captures(r#"((a) @b (#eq? @b "@c"))"#), ["b", "b"]);
    assert_eq!(captures(r#"((a) @b (#eq? @b "\"@c"))"#), ["b", "b"]);
    assert_eq!(captures("(a) @b ; @c\n(d) @e"), ["b", "e"]);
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
            "dispatch_verbs" => format!("#{{ slot: {slot}, owner: #{{ Class: \"C\" }} }}"),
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

/// Loading a plugin `id` whose `checks()` is `checks`.
fn with_checks(id: &str, checks: &str) -> Result<super::rhai_host::RhaiPlugin, String> {
    let engine = std::sync::Arc::new(super::rhai_host::make_engine());
    super::rhai_host::RhaiPlugin::from_source(
        &format!(
            "fn id() {{ \"{id}\" }}\nfn api() {{ {PLUGIN_API} }}\nfn language() {{ \"perl\" }}\nfn triggers() {{ [] }}\n\
             fn checks() {{ {checks} }}\n"
        ),
        engine,
    )
}

#[test]
fn a_check_name_no_ignore_can_write_refuses_the_plugin() {
    let err = with_checks("p", "[ #{ name: \"todo, left\" } ]").err().expect("refused");
    assert!(err.contains("checks() entry 1") && err.contains("`todo, left`"), "{err}");
}

#[test]
fn a_check_listed_twice_refuses_the_plugin() {
    let err = with_checks("p", "[ #{ name: \"todo-left\" }, #{ name: \"todo-left\" } ]").err().expect("refused");
    assert_eq!(err, "plugin `p` checks() entry 2: `todo-left` is listed twice");
}

#[test]
fn a_plugin_loads_with_a_check_name_already_taken() {
    let mut reg = super::PluginRegistry::new();
    reg.register(Box::new(with_checks("first", "[ #{ name: \"todo-left\" } ]").expect("loads")));
    reg.register(Box::new(
        with_checks("second", "[ #{ name: \"todo-left\" }, #{ name: \"unresolved-method\" }, #{ name: \"mine\" } ]").expect("loads"),
    ));
    assert_eq!(reg.check_names().collect::<Vec<_>>(), ["todo-left", "todo-left", "unresolved-method", "mine"]);
    let second = reg.all().nth(1).unwrap();
    assert_eq!(reg.check_shared_with(second, "todo-left").as_deref(), Some("plugin `first`"));
    assert_eq!(reg.check_shared_with(second, "unresolved-method").as_deref(), Some("perl-lsp"));
    assert_eq!(reg.check_shared_with(second, "mine"), None);
}

/// A check that could never be asked refuses the plugin, and says why.
#[test]
fn a_check_that_asks_about_nothing_there_refuses_the_plugin() {
    let refusal = |check: &str, hook: &str| {
        let pattern = "#{ name: \"send\", query: \"(method_call_expression) @sent\" }";
        with_manifests(&format!("fn patterns() {{ [ {pattern} ] }}\nfn checks() {{ [ #{{ name: \"n\", {check} }} ] }}\n{hook}")).err()
    };
    let hook = "fn on_check(name, site) { [] }";
    assert_eq!(refusal("on: \"send\", asks: #{ sent: [\"undef\"] }", hook), None);
    assert!(refusal("on: \"send\", asks: #{ sent: [\"undefined\"] }", hook).expect("refused").contains("undefined"));
    for (check, hook, says) in [
        ("on: \"sned\", asks: #{ sent: [\"undef\"] }", hook, "on: patterns() has no `sned`"),
        ("on: \"send\", asks: #{ to: [\"undef\"] }", hook, "asks: pattern `send` has no capture `@to`, nor one in bind_args"),
        ("on: \"send\"", hook, "`on` needs `asks`: say what `on_check` is to be told"),
        ("asks: #{ sent: [\"undef\"] }", hook, "`asks` needs `on`, the pattern whose captures it names"),
        ("on: \"send\", asks: #{ sent: [\"undef\"] }", "", "has `on`, so it needs `fn on_check(name, site)`"),
    ] {
        assert_eq!(refusal(check, hook), Some(format!("plugin `p` check `n` {says}")));
    }
}
