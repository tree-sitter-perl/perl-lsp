//! Rhai-scripted plugin support.
//!
//! A `RhaiPlugin` wraps a compiled Rhai script that exposes top-level
//! functions: `id()`, `triggers()`, `patterns()` + `on_match(pattern, m)`,
//! and/or `on_use(ctx)`. Each callback returns an array of emission object-maps
//! that convert back into strongly-typed `EmitAction` values.
//!
//! All context and emission data crosses the script boundary as Rhai `Dynamic`
//! — we never hand out mutable references to the builder. This keeps scripts
//! pure and lets us test them as functions from input to action list.

use std::sync::Arc;

use rhai::{
    serde::to_dynamic,
    Array, Dynamic, Engine, AST,
};

use crate::model::conventions::PERL_LANGUAGE;
use crate::model::file_analysis::{HashKeyOwner, ListForm, PluginDiagnostic, Span};
use crate::model::witnesses::StatedType;
use tree_sitter::Point;

use super::{
    AttributeMacro, CheckAnswers, CompletionQueryContext, PluginWarning, ConstraintParam, DispatchVerb, EmitAction,
    FrameworkModeMaker, FrameworkPlugin, NumberTest, PathFunction, RefTagFunction, TypeCheckFunction, TypeCheckMethod, ParamType, PluginCompletionAnswer, PluginSigHelpAnswer,
    SigHelpQueryContext, Trigger, TypeOverride, UseContext,
};

/// An engine built with our helpers and type registrations. Engines are
/// cheap to reuse; scripts share one instance across all callbacks.
pub fn make_engine() -> Engine {
    let mut engine = Engine::new();
    engine.set_max_expr_depths(64, 64);
    // A runaway Rhai script (infinite loop, stuck on a bad input) would
    // otherwise hang the LSP build thread indefinitely.
    engine.set_max_operations(crate::util::settings::BuildBudget::PluginOperations.in_force());

    // Shorthand constructors for `HashKeyOwner` — Rhai scripts avoid writing
    // enum discriminants by using these helper functions.
    engine.register_fn("owner_sub", |package: String, name: String| {
        let pkg = if package.is_empty() { None } else { Some(package) };
        let owner = HashKeyOwner::Sub { package: pkg, name };
        to_dynamic(owner).unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn("owner_sub_unscoped", |name: String| {
        let owner = HashKeyOwner::Sub { package: None, name };
        to_dynamic(owner).unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn("owner_class", |class: String| {
        let owner = HashKeyOwner::Class(class);
        to_dynamic(owner).unwrap_or(Dynamic::UNIT)
    });
    // A plugin-owned column (DBIC / Class::Accessor) — distinct from `Class` so
    // a `$row->{col}` deref never reaches it (see `HashKeyOwner::Bridged`).
    engine.register_fn("owner_bridged", |class: String| {
        let owner = HashKeyOwner::Bridged { class };
        to_dynamic(owner).unwrap_or(Dynamic::UNIT)
    });

    fn given<T: serde::Serialize>(part: T) -> Dynamic {
        to_dynamic(part).unwrap_or(Dynamic::UNIT)
    }
    engine
        .register_type_with_name::<UseContext>("UseContext")
        .register_get("module_name", |ctx: &mut UseContext| given(&ctx.module_name))
        .register_get("args", |ctx: &mut UseContext| given(&*ctx.args))
        .register_get("negated", |ctx: &mut UseContext| ctx.negated)
        .register_get("current_package", |ctx: &mut UseContext| given(&ctx.current_package))
        .register_get("span", |ctx: &mut UseContext| given(ctx.span));

    // The types a plugin states, each an opaque value (`StatedType`) a
    // script holds, nests and hands back. Unit where a script has none to
    // give is anything at all: `ArrayRef[Any]` is a list of anything.
    let held = |d: &Dynamic| decode::<StatedType>(d).ok();
    let any = move |d: &Dynamic| held(d).unwrap_or_else(StatedType::unknown);
    engine.register_fn("type_string", || given(StatedType::string()));
    engine.register_fn("type_numeric", || given(StatedType::number()));
    engine.register_fn("type_bool", || given(StatedType::boolean()));
    engine.register_fn("type_undef", || given(StatedType::null()));
    engine.register_fn("type_hashref", || given(StatedType::any_map()));
    engine.register_fn("type_arrayref", || given(StatedType::any_list()));
    engine.register_fn("type_coderef", || given(StatedType::callable(None)));
    engine.register_fn("type_regexp", || given(StatedType::regexp()));
    engine.register_fn("type_class", |class: String| given(StatedType::class(class)));

    // What a constraint constrains: a nested constructor param
    // (`Maybe[InstanceOf['Foo']]`) arrives as the constraint `ty`, and a
    // passthrough fold asks it for its inner. Unit for a `ty` that is no
    // constraint (or `()`), so the fold declines cleanly.
    engine.register_fn("constrained_inner", move |ty: Dynamic| given(held(&ty).and_then(|t| t.constrained_inner())));

    // `Maybe[T]` is undef or T. Unit in, unit out, so a fold can pipe a
    // declined inner straight through without re-checking it.
    engine.register_fn("type_optional", move |inner: Dynamic| given(held(&inner).map(StatedType::maybe_undef)));

    // A slot that may be absent (`Optional[Int]` in a `Dict` or `Tuple`),
    // which a `Maybe` (present, maybe undef) is not.
    engine.register_fn("type_hoped", move |inner: Dynamic| given(held(&inner).map(StatedType::maybe_absent)));

    // The containers a constraint states.
    engine.register_fn("type_list", move |elem: Dynamic| given(StatedType::list_of(any(&elem), ListForm::Ref)));
    engine.register_fn("type_map", move |key: Dynamic, value: Dynamic| {
        given(StatedType::map_of(any(&key), any(&value), ListForm::Ref))
    });
    // A tuple entry by entry; a list of values (`type_values`) splices in.
    engine.register_fn("type_tuple", move |entries: Array| {
        given(StatedType::declared_tuple(entries.iter().map(any).collect(), ListForm::Ref))
    });
    // A shape: each entry a `[key, type]` pair, or a map of values
    // (`type_values`) whose value every other key holds.
    engine.register_fn("type_shape", move |entries: Array| {
        let mut keys = Vec::new();
        let mut rest = None;
        for e in entries {
            let Some(pair) = e.clone().try_cast::<Array>() else {
                rest = any(&e).values_of_pairs().or(rest);
                continue;
            };
            if let [k, v] = pair.as_slice() {
                if let Some(k) = k.clone().try_cast::<String>() {
                    keys.push((k, any(v)));
                }
            }
        }
        given(StatedType::shape_of(keys, rest, ListForm::Ref))
    });
    // A container as its values (`Slurpy[ArrayRef[Str]]`).
    engine.register_fn("type_values", move |t: Dynamic| given(any(&t).as_values()));

    // Wrap a resolved inner as the constraint VALUE, or — passed unit — as a
    // constraint whose inner is not expressible (`Object`, `Any`, a bare
    // `InstanceOf`). The distinction is the point: a plugin returning unit
    // from its fold means "not my vocabulary" and the name may be a class,
    // while a constraint with no inner means "mine, and it constrains
    // nothing I can name". Collapsing them is what makes a registered type
    // look like a user class.
    engine.register_fn("type_constraint", move |inner: Dynamic| given(StatedType::constraint(held(&inner))));

    // Mark a param-list's first element as the implicit invocant.
    // Framework callbacks typically receive the receiver as their
    // first positional (`$c` for Mojolicious helpers, `$self_in`
    // for Mojo::EventEmitter handlers, etc.); the plugin knows
    // this, the core does not. Running the array through this
    // helper tells sig help / hover / outline to drop param 0 at
    // display time without the core matching on names.
    // Is this a name a caller could actually invoke — a Perl identifier, or a
    // `::`-qualified chain of them? A plugin minting a symbol from folded text
    // must ask, because a fold can hand back an unresolved interpolation, a
    // sigil, or an empty string, and a symbol named `$_` is not reachable by
    // any call. Same predicate the native completion sources gate on
    // (`conventions::is_callable_sub_name`), same name on both sides.
    engine.register_fn("is_callable_sub_name", |name: &str| -> bool {
        crate::model::conventions::is_callable_sub_name(name, &crate::model::conventions::PERL_SPELLINGS)
    });

    engine.register_fn("as_invocant_params", |list: Array| -> Array {
        let mut out = list;
        if let Some(first) = out.get_mut(0) {
            if let Ok(mut m) = first.as_map_mut() {
                m.insert("is_invocant".into(), Dynamic::from(true));
            }
        }
        out
    });

    // Subspan helper: plugins frequently want to narrow a parser-given
    // span (e.g. a whole string literal) down to a portion of its
    // content (the method-name half of `"Controller#action"`). This
    // returns a new span on the same row with columns offset from
    // `base`'s start. Plugins pass column *deltas* — 0 for "start of
    // base", `len(content)` for "end" — and we compute the absolute
    // columns.
    engine.register_fn(
        "subspan_cols",
        |base: Dynamic, col_start_delta: i64, col_end_delta: i64| -> Dynamic {
            let Ok(span) = decode::<Span>(&base) else { return Dynamic::UNIT; };
            let start = Point::new(
                span.start.row,
                (span.start.column as i64 + col_start_delta).max(0) as usize,
            );
            let end = Point::new(
                span.start.row,
                (span.start.column as i64 + col_end_delta).max(0) as usize,
            );
            to_dynamic(Span { start, end }).unwrap_or(Dynamic::UNIT)
        },
    );

    // `words(args)` — the texts of an argument list in order, an array
    // literal's among them: `-except => [qw(a b)]` gives `-except`, `a`, `b`.
    engine.register_fn("words", |args: Array| -> Array {
        let mut out = Array::new();
        for arg in &args {
            let word = arg_map_field(arg, "string_value");
            if word.is_string() {
                out.push(word);
            } else if let Ok(items) = arg_map_field(&arg_map_field(arg, "value_shape"), "ArrayItems").into_array() {
                out.extend(items);
            }
        }
        out
    });

    // `classified_pairs(args, start)` — THE shared keyval-pairing primitive
    // over a flat `ctx.args`. Pairs `args[start]`,`args[start+1]` as
    // `(key, value)`, stepping by two — separator-agnostic (`k => v` and
    // `'k', v` walk identically), `start` skips a leading positional head
    // (a route target / attr name). The key is the even arg's `value_shape`
    // Str; the value is the odd arg's full classified `value_shape`, so a
    // caller branches on `p.value.Str` / `p.value.HashPairs` / etc. Lives in
    // the host (not copied per plugin) so `to`, Moo `has`, and any future
    // keyval verb share one implementation. Args reach here already peeled
    // flat (`Builder::flat_call_args`), so the nested `has 'x' => (...)`
    // form pairs the same as the flat `has 'x', k => v` one.
    engine.register_fn("classified_pairs", |args: Array, start: i64| -> Array {
        let mut out = Array::new();
        if start < 0 {
            return out;
        }
        let mut i = start as usize;
        while i + 1 < args.len() {
            let key = arg_map_field(&arg_map_field(&args[i], "value_shape"), "Str");
            if let Ok(key) = key.into_string() {
                let val_arg = &args[i + 1];
                let mut m = rhai::Map::new();
                m.insert("key".into(), key.into());
                m.insert("key_span".into(), arg_map_field(&args[i], "span"));
                // The key's CONTENT span (inside the quotes) is what a rename
                // rewrites, and its candidate set is what a loop registration
                // fans out over — a pair walk that drops them forces every
                // caller to re-walk the raw args for what it already paired.
                m.insert(
                    "key_content_span".into(),
                    arg_map_field(&args[i], "content_span"),
                );
                m.insert("key_values".into(), arg_map_field(&args[i], "string_values"));
                m.insert("value".into(), arg_map_field(val_arg, "value_shape"));
                m.insert(
                    "value_content_span".into(),
                    arg_map_field(val_arg, "content_span"),
                );
                m.insert("value_span".into(), arg_map_field(val_arg, "span"));
                // A callback-valued pair is the common registration shape
                // (`name => sub {…}`): the handler's signature belongs to the
                // pair, not to a second lookup.
                m.insert("value_sub_params".into(), arg_map_field(val_arg, "sub_params"));
                out.push(Dynamic::from_map(m));
            }
            i += 2;
        }
        out
    });

    engine
}

/// A field of a value a plugin was handed, `()` where it has none.
fn arg_map_field(d: &Dynamic, key: &str) -> Dynamic {
    d.read_lock::<rhai::Map>().and_then(|m| m.get(key).cloned()).unwrap_or(Dynamic::UNIT)
}

/// What a decode refused, in the plugin author's words: rhai calls a bad
/// value a syntax error and names a type by its path in this crate.
fn said(e: &rhai::EvalAltResult) -> String {
    if let rhai::EvalAltResult::ErrorMismatchOutputType(wanted, got, _) = e {
        let leaf = wanted.rsplit(|c: char| !c.is_alphanumeric()).next();
        return format!("expected {}, got {got}", leaf.unwrap_or(wanted));
    }
    let text = e.to_string();
    text.strip_prefix("Syntax error: ").map_or_else(|| text.clone(), str::to_string)
}

/// Decode what a script handed over: the one door every manifest entry,
/// emission and answer comes in by. A key nothing reads is an error naming it,
/// because `selction_span` leaves the field it meant at its default and the
/// plugin quietly does less. Asked of the decode itself, so a new type or
/// field needs no attribute to be covered. What serde buffers before decoding
/// (`OverrideReturn`'s untagged types) reads as consumed whole.
pub(super) fn decode<T: serde::de::DeserializeOwned>(value: &Dynamic) -> Result<T, String> {
    use serde::de::IntoDeserializer;
    let mut unknown = Vec::new();
    let mut at = serde_path_to_error::Track::new();
    let mut note = |path: serde_ignored::Path| unknown.push(path.to_string());
    let read = serde_path_to_error::Deserializer::new(value.into_deserializer(), &mut at);
    let decoded = serde_ignored::deserialize(read, &mut note);
    let decoded = decoded.map_err(|e: Box<rhai::EvalAltResult>| match at.path() {
        path if path.iter().next().is_some() => format!("`{path}`: {}", said(&e)),
        _ => said(&e),
    })?;
    match unknown.as_slice() {
        [] => Ok(decoded),
        [key] => Err(format!("unknown key `{key}`")),
        keys => Err(format!("unknown keys `{}`", keys.join("`, `"))),
    }
}

/// Read an optional list-shaped manifest hook: a missing fn is empty, a
/// failed call or a bad element refuses the plugin, naming the entry: a
/// misspelt word in one would otherwise leave the rule off and say so only
/// in a log.
///
/// Every manifest family shares this contract, because one transcription per
/// family is how the families drift apart. `topic_route_dsl` is deliberately
/// not here: it reads a single map, not an array.
fn read_manifest_list<T: serde::de::DeserializeOwned>(
    engine: &Engine,
    ast: &AST,
    signatures: &[String],
    id: &str,
    fn_name: &str,
) -> Result<Vec<T>, String> {
    if !signatures.iter().any(|n| n == fn_name) {
        return Ok(Vec::new());
    }
    engine
        .call_fn::<Array>(&mut rhai::Scope::new(), ast, fn_name, ())
        .map_err(|e| format!("plugin `{id}` {fn_name}(): {e}"))?
        .iter()
        .enumerate()
        .map(|(i, d)| {
            decode::<T>(d).map_err(|e| format!("plugin `{id}` {fn_name}() entry {}: {e}", i + 1))
        })
        .collect()
}

/// A script compiled as far as saying what it is: its `id()`, `api()` and
/// `language()`. The manifests are read only from a script written for the
/// language being served.
struct Script {
    id: String,
    language: String,
    engine: Arc<Engine>,
    ast: AST,
}

impl Script {
    fn compile(source: &str, engine: Arc<Engine>) -> Result<Self, String> {
        let ast = engine
            .compile(source)
            .map_err(|e| format!("rhai compile: {}", e))?;

        let id: String = engine
            .call_fn(&mut rhai::Scope::new(), &ast, "id", ())
            .map_err(|e| format!("rhai `id()`: {}", e))?;
        let defines = |name: &str| ast.iter_functions().any(|f| f.name == name);

        // Checked before any other hook is read: a plugin written for
        // another API may read a manifest shape this host no longer means.
        let api: i64 = if defines("api") {
            engine
                .call_fn(&mut rhai::Scope::new(), &ast, "api", ())
                .map_err(|e| format!("rhai `api()`: {}", e))?
        } else {
            log::warn!("plugin `{}` declares no `api()`; reading it as plugin API 1", id);
            1
        };
        if api != crate::build::plugin::PLUGIN_API {
            return Err(format!(
                "plugin `{}` is written for plugin API {}; this perl-lsp speaks API {} \
                 (see docs/PLUGIN_AUTHORING.md, API versions)",
                id,
                api,
                crate::build::plugin::PLUGIN_API
            ));
        }

        if !defines("language") {
            return Err(format!(
                "plugin `{id}` does not say which language it is for: add `fn language() {{ \"perl\" }}`"
            ));
        }
        let language: String = engine
            .call_fn(&mut rhai::Scope::new(), &ast, "language", ())
            .map_err(|e| format!("rhai `language()`: {}", e))?;
        Ok(Script { id, language, engine, ast })
    }

    /// Whether the script is for `language`, or why it is for none this
    /// build serves.
    fn is_for(&self, language: &str) -> Result<bool, String> {
        language_is_served(&self.id, &self.language)?;
        Ok(self.language == language)
    }
}

/// A plugin for a language this build has no driver for is an error: a
/// misspelt one would otherwise never run and never say so.
fn language_is_served(id: &str, language: &str) -> Result<(), String> {
    let served = crate::build::language_driver::LanguageRegistry::compiled().languages();
    if served.contains(&language) {
        return Ok(());
    }
    Err(format!("plugin `{id}` is for language `{language}`; this build serves: {}", served.join(", ")))
}

/// The hooks core calls only while it reads Perl: the pattern and use hooks,
/// the cursor hooks, and the manifests about Perl's subs, classes and types.
pub(super) const PERL_HOOKS: &[&str] = &[
    "patterns", "on_match", "on_check", "on_use", "on_signature_help", "on_completion",
    "overrides", "dispatch_verbs", "load_verbs", "param_types",
    "type_constraint_names", "type_constraint_inner", "rails",
    "role_makers", "framework_mode_makers", "ref_tag_functions", "number_tests", "path_functions", "stubs",
    "type_check_functions", "type_check_methods", "constraint_libraries",
    "column_keyed_verbs", "containers", "input_keys", "callback_contracts", "class_names", "checks", "meta_methods",
    "topic_route_dsl",
];

/// The hook the pack analyze path reads for its own language.
pub(super) const PACK_HOOK: &str = "attribute_macros";

/// Functions core once called in a plugin and no longer does, with what says
/// the same thing now. Read as a helper of the plugin's own, one would load
/// and do nothing.
pub(super) const GONE_HOOKS: &[(&str, &str)] = &[
    ("on_function_call", "match the call in `patterns()` and answer in `on_match`"),
    ("on_method_call", "match the call in `patterns()` and answer in `on_match`"),
    ("arg_name_verbs", "read the names with the `list` or `args` projection of a pattern"),
    ("fluent_verbs", "say it in `overrides()`: `returns: \"$_[0]\"` for each method"),
    ("list_fluent_verbs", "say it in `overrides()`: `returns: \"wantarray ? @x : $_[0]\"` for each method"),
    ("app_surface_consumers", "name the place and the classes that look there in `rails()`"),
    ("prototypes", "declare the subs in `stubs()`: `sub first(&@);`"),
];

/// Whether core ever calls `function` in a plugin for `language`. A function
/// that is no hook is the plugin's own helper.
pub(super) fn hook_runs_for(function: &str, language: &str) -> bool {
    match language == PERL_LANGUAGE {
        true => function != PACK_HOOK,
        false => !PERL_HOOKS.contains(&function),
    }
}

pub struct RhaiPlugin {
    id: String,
    language: String,
    triggers: Vec<Trigger>,
    overrides: Vec<TypeOverride>,
    dispatch_verbs: Vec<DispatchVerb>,
    #[cfg_attr(not(feature = "cpp"), allow(dead_code))]
    attribute_macros: Vec<AttributeMacro>,
    load_verbs: Vec<crate::build::plugin::LoadVerb>,
    param_types: Vec<ParamType>,
    type_constraint_names: Vec<String>,
    rails: Vec<crate::model::file_analysis::Rail>,
    role_makers: Vec<String>,
    stubs: Vec<crate::build::plugin::Stub>,
    framework_mode_makers: Vec<FrameworkModeMaker>,
    ref_tag_functions: Vec<RefTagFunction>,
    number_tests: Vec<NumberTest>,
    path_functions: Vec<PathFunction>,
    type_check_functions: Vec<TypeCheckFunction>,
    type_check_methods: Vec<TypeCheckMethod>,
    constraint_libraries: Vec<String>,
    column_keyed_verbs: Vec<crate::build::plugin::ArgSlot>,
    containers: Vec<crate::model::file_analysis::Container>,
    input_keys: Vec<crate::build::plugin::InputKeys>,
    callback_contracts: Vec<crate::build::plugin::CallbackContract>,
    class_names: Vec<crate::model::class_names::ClassNames>,
    checks: Vec<crate::build::plugin::PluginCheck>,
    meta_methods: Vec<String>,
    topic_route_dsl: Option<crate::build::plugin::TopicRouteDsl>,
    patterns: Vec<crate::build::plugin::PatternSpec>,
    engine: Arc<Engine>,
    ast: Arc<AST>,
    has_on_match: bool,
    has_type_constraint_inner: bool,
    has_on_use: bool,
    has_on_signature_help: bool,
    has_on_completion: bool,
}

impl RhaiPlugin {
    /// Compile a script from source text and interrogate its metadata
    /// (`id()`, `triggers()`) up-front so dispatch is cheap.
    pub fn from_source(
        source: &str,
        engine: Arc<Engine>,
    ) -> Result<Self, String> {
        Self::read(Script::compile(source, engine)?)
    }

    fn read(script: Script) -> Result<Self, String> {
        let Script { id, language, engine, ast } = script;

        let trig_dyn: Array = engine
            .call_fn(&mut rhai::Scope::new(), &ast, "triggers", ())
            .map_err(|e| format!("rhai `triggers()`: {}", e))?;

        let mut triggers = Vec::with_capacity(trig_dyn.len());
        for (i, d) in trig_dyn.iter().enumerate() {
            let t: Trigger = decode(d)
                .map_err(|e| format!("plugin `{id}` triggers() entry {}: {e}", i + 1))?;
            triggers.push(t);
        }

        let signatures: Vec<String> = ast
            .iter_functions()
            .map(|f| f.name.to_string())
            .collect();
        if let Some((hook, instead)) = GONE_HOOKS.iter().find(|(gone, _)| signatures.iter().any(|f| f == gone)) {
            return Err(format!("plugin `{id}` defines `{hook}()`, which the plugin API no longer has: {instead}"));
        }
        if let Some(hook) = signatures.iter().find(|f| !hook_runs_for(f, &language)) {
            return Err(format!("plugin `{id}` defines `{hook}`, which never runs for language `{language}`"));
        }
        // Every list-shaped manifest hook shares ONE contract — see
        // `read_manifest_list`. Adding a manifest family is a line here plus
        // a field.
        let overrides: Vec<TypeOverride> =
            read_manifest_list(&engine, &ast, &signatures, &id, "overrides")?;
        let dispatch_verbs: Vec<DispatchVerb> =
            read_manifest_list(&engine, &ast, &signatures, &id, "dispatch_verbs")?;
        let attribute_macros: Vec<AttributeMacro> =
            read_manifest_list(&engine, &ast, &signatures, &id, "attribute_macros")?;
        let load_verbs: Vec<crate::build::plugin::LoadVerb> =
            read_manifest_list(&engine, &ast, &signatures, &id, "load_verbs")?;
        let param_types: Vec<ParamType> =
            read_manifest_list(&engine, &ast, &signatures, &id, "param_types")?;
        if let Some(p) = param_types.iter().find(|p| !matches!(p.param, crate::model::file_analysis::SlotPlace::FromStart(_))) {
            return Err(format!("plugin `{id}` param_types(): `param` of `{}` counts `from_start`", p.ty.text()));
        }
        let type_constraint_names: Vec<String> =
            read_manifest_list(&engine, &ast, &signatures, &id, "type_constraint_names")?;
        let rails: Vec<crate::model::file_analysis::Rail> =
            read_manifest_list(&engine, &ast, &signatures, &id, "rails")?;
        if let Some(r) = rails.iter().find(|r| r.reached_from.is_empty()) {
            return Err(format!("plugin `{id}` rails(): no class reaches `{}`: list the classes in `reached_from`", r.name));
        }
        let role_makers: Vec<String> =
            read_manifest_list(&engine, &ast, &signatures, &id, "role_makers")?;
        let framework_mode_makers: Vec<FrameworkModeMaker> =
            read_manifest_list(&engine, &ast, &signatures, &id, "framework_mode_makers")?;
        let ref_tag_functions: Vec<RefTagFunction> =
            read_manifest_list(&engine, &ast, &signatures, &id, "ref_tag_functions")?;
        let number_tests: Vec<NumberTest> =
            read_manifest_list(&engine, &ast, &signatures, &id, "number_tests")?;
        let path_functions: Vec<PathFunction> =
            read_manifest_list(&engine, &ast, &signatures, &id, "path_functions")?;
        let stubs: Vec<crate::build::plugin::Stub> =
            read_manifest_list(&engine, &ast, &signatures, &id, "stubs")?;
        let type_check_functions: Vec<TypeCheckFunction> =
            read_manifest_list(&engine, &ast, &signatures, &id, "type_check_functions")?;
        let type_check_methods: Vec<TypeCheckMethod> =
            read_manifest_list(&engine, &ast, &signatures, &id, "type_check_methods")?;
        let constraint_libraries: Vec<String> =
            read_manifest_list(&engine, &ast, &signatures, &id, "constraint_libraries")?;
        let column_keyed_verbs: Vec<crate::build::plugin::ArgSlot> =
            read_manifest_list(&engine, &ast, &signatures, &id, "column_keyed_verbs")?;
        let containers: Vec<crate::model::file_analysis::Container> =
            read_manifest_list(&engine, &ast, &signatures, &id, "containers")?;
        // A verb is a method: its rule holds on a receiver of the slot's class.
        for (family, slots) in [
            ("dispatch_verbs", dispatch_verbs.iter().map(|v| &v.slot).collect::<Vec<_>>()),
            ("load_verbs", load_verbs.iter().map(|v| &v.slot).collect()),
            ("column_keyed_verbs", column_keyed_verbs.iter().collect()),
        ] {
            if let Some(slot) = slots.into_iter().find(|s| s.method().is_none()) {
                return Err(format!("plugin `{id}` {family}(): the target is a `Method`, not {:?}", slot.target));
            }
        }
        if let Some(slot) = column_keyed_verbs.iter().find(|s| !matches!(s.place, crate::model::file_analysis::SlotPlace::FromStart(_))) {
            return Err(format!("plugin `{id}` column_keyed_verbs(): the place of {:?} counts `from_start`", slot.target));
        }
        for slot in load_verbs.iter().filter_map(|v| v.config_to.as_ref()) {
            slot.config().map_err(|e| format!("plugin `{id}` load_verbs(): {e}"))?;
        }
        let input_keys: Vec<crate::build::plugin::InputKeys> =
            read_manifest_list(&engine, &ast, &signatures, &id, "input_keys")?;
        let callback_contracts: Vec<crate::build::plugin::CallbackContract> =
            read_manifest_list(&engine, &ast, &signatures, &id, "callback_contracts")?;
        let class_names: Vec<crate::model::class_names::ClassNames> =
            read_manifest_list(&engine, &ast, &signatures, &id, "class_names")?;
        for (i, row) in class_names.iter().enumerate() {
            row.check().map_err(|e| format!("plugin `{id}` class_names() entry {}: {e}", i + 1))?;
        }
        let checks: Vec<crate::build::plugin::PluginCheck> =
            read_manifest_list(&engine, &ast, &signatures, &id, "checks")?;
        if let Some(i) = (1..checks.len()).find(|&i| checks[..i].iter().any(|c| c.name == checks[i].name)) {
            return Err(format!("plugin `{id}` checks() entry {}: `{}` is listed twice", i + 1, checks[i].name));
        }
        let meta_methods: Vec<String> =
            read_manifest_list(&engine, &ast, &signatures, &id, "meta_methods")?;
        let patterns: Vec<crate::build::plugin::PatternSpec> =
            read_manifest_list(&engine, &ast, &signatures, &id, "patterns")?;
        for spec in &patterns {
            spec.check().map_err(|e| format!("plugin `{id}` pattern `{}` {e}", spec.name))?;
        }
        for check in &checks {
            check.check(&patterns).map_err(|e| format!("plugin `{id}` check `{}` {e}", check.name))?;
            if check.on.is_some() && !signatures.iter().any(|n| n == "on_check") {
                return Err(format!("plugin `{id}` check `{}` has `on`, so it needs `fn on_check(name, site)`", check.name));
            }
        }
        for (family, slot) in dispatch_verbs
            .iter()
            .map(|v| ("dispatch_verbs", &v.slot))
            .chain(load_verbs.iter().map(|v| ("load_verbs", &v.slot)))
            .chain(input_keys.iter().map(|k| ("input_keys", &k.slot)))
            .chain(callback_contracts.iter().map(|c| ("callback_contracts", &c.slot)))
        {
            slot.check().map_err(|e| format!("plugin `{id}` {family}(): {e}"))?;
        }

        // `topic_route_dsl()` — optional manifest map.
        let topic_route_dsl: Option<crate::build::plugin::TopicRouteDsl> =
            if signatures.iter().any(|n| n == "topic_route_dsl") {
                let map = engine
                    .call_fn::<Dynamic>(&mut rhai::Scope::new(), &ast, "topic_route_dsl", ())
                    .map_err(|e| format!("plugin `{id}` topic_route_dsl(): {e}"))?;
                Some(decode(&map).map_err(|e| format!("plugin `{id}` topic_route_dsl(): {e}"))?)
            } else {
                None
            };

        Ok(Self {
            has_on_match: signatures.iter().any(|n| n == "on_match"),
            has_type_constraint_inner: signatures.iter().any(|n| n == "type_constraint_inner"),
            has_on_use: signatures.iter().any(|n| n == "on_use"),
            has_on_signature_help: signatures.iter().any(|n| n == "on_signature_help"),
            has_on_completion: signatures.iter().any(|n| n == "on_completion"),
            id,
            language,
            triggers,
            overrides,
            dispatch_verbs,
            attribute_macros,
            load_verbs,
            param_types,
            type_constraint_names,
            rails,
            role_makers,
            stubs,
            framework_mode_makers,
            ref_tag_functions,
            number_tests,
            path_functions,
            type_check_functions,
            type_check_methods,
            constraint_libraries,
            column_keyed_verbs,
            containers,
            input_keys,
            callback_contracts,
            class_names,
            checks,
            meta_methods,
            topic_route_dsl,
            patterns,
            engine,
            ast: Arc::new(ast),
        })
    }

    /// Call a Rhai query hook that returns a single map (sig help)
    /// or nil. Returns `None` if the script's fn returned unit or
    /// the call failed — plugins stay silent unless they have
    /// something to contribute.
    fn call_opt_map<T: serde::de::DeserializeOwned>(&self, fn_name: &str, arg: Dynamic) -> Option<T> {
        let out: Result<Dynamic, _> =
            self.engine.call_fn(&mut rhai::Scope::new(), &self.ast, fn_name, (arg,));
        let v = match out {
            Ok(v) => v,
            Err(e) => {
                // A Rhai call failure is a plugin bug (bad script, kill
                // switch triggered, panic inside the VM) — log at
                // ERROR, not warn. `warn!` gets filtered by default
                // log levels and the user sees missing features with
                // no hint.
                log::error!("plugin `{}`::{} failed: {}", self.id, fn_name, e);
                return None;
            }
        };
        if v.is_unit() { return None; }
        match decode::<T>(&v) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                log::error!("plugin `{}`::{} bad return: {}", self.id, fn_name, e);
                None
            }
        }
    }

    fn dispatch(&self, fn_name: &str, arg: Dynamic) -> Vec<EmitAction> {
        self.dispatch_args(fn_name, (arg,))
    }

    /// The N-ary sibling of `dispatch` — `on_match` takes
    /// `(pattern_name, ctx)`. Same fail-safe emission decoding.
    fn dispatch_args(&self, fn_name: &str, args: impl rhai::FuncArgs) -> Vec<EmitAction> {
        self.call_list(fn_name, args, |a| self.reports_its_own_check(a))
    }

    /// Call a hook that returns a list, reading each entry and leaving out,
    /// with an error in the log, one that can't be read or `accept` refuses.
    fn call_list<T: serde::de::DeserializeOwned>(
        &self,
        fn_name: &str,
        args: impl rhai::FuncArgs,
        accept: impl Fn(T) -> Result<T, String>,
    ) -> Vec<T> {
        let out: Result<Array, _> =
            self.engine.call_fn(&mut rhai::Scope::new(), &self.ast, fn_name, args);
        let arr = match out {
            Ok(a) => a,
            Err(e) => {
                log::error!("plugin `{}`::{} failed: {}", self.id, fn_name, e);
                return Vec::new();
            }
        };
        arr.iter()
            .enumerate()
            .filter_map(|(i, d)| {
                decode::<T>(d)
                    .and_then(&accept)
                    .map_err(|e| log::error!("plugin `{}` {fn_name}() entry {}: {e}", self.id, i + 1))
                    .ok()
            })
            .collect()
    }

    /// A diagnostic's `code` is one `checks()` lists: any other could be
    /// neither named in an ignore comment nor told from a typo there.
    fn reports_its_own_check(&self, action: EmitAction) -> Result<EmitAction, String> {
        match &action {
            EmitAction::Diagnostic { code, .. } if !self.checks.iter().any(|c| c.name == *code) => {
                Err(format!("`code`: `{code}` is not in checks(); add `#{{ name: \"{code}\" }}` there"))
            }
            _ => Ok(action),
        }
    }
}

impl RhaiPlugin {
    /// The language this plugin is written for (its `language()`).
    pub fn language(&self) -> &str {
        &self.language
    }

    /// Refuses a plugin whose language this build does not serve.
    pub fn language_is_served(&self) -> Result<(), String> {
        language_is_served(&self.id, &self.language)
    }
}

impl FrameworkPlugin for RhaiPlugin {
    fn id(&self) -> &str {
        &self.id
    }

    fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }

    fn overrides(&self) -> &[TypeOverride] {
        &self.overrides
    }

    fn dispatch_verbs(&self) -> &[DispatchVerb] {
        &self.dispatch_verbs
    }

    fn attribute_macros(&self) -> &[AttributeMacro] {
        &self.attribute_macros
    }

    fn load_verbs(&self) -> &[crate::build::plugin::LoadVerb] {
        &self.load_verbs
    }

    fn param_types(&self) -> &[ParamType] {
        &self.param_types
    }

    fn type_constraint_names(&self) -> &[String] {
        &self.type_constraint_names
    }

    fn rails(&self) -> &[crate::model::file_analysis::Rail] {
        &self.rails
    }

    fn role_makers(&self) -> &[String] {
        &self.role_makers
    }

    fn stubs(&self) -> &[crate::build::plugin::Stub] {
        &self.stubs
    }

    fn framework_mode_makers(&self) -> &[FrameworkModeMaker] {
        &self.framework_mode_makers
    }

    fn number_tests(&self) -> &[NumberTest] {
        &self.number_tests
    }
    fn path_functions(&self) -> &[PathFunction] {
        &self.path_functions
    }
    fn ref_tag_functions(&self) -> &[RefTagFunction] {
        &self.ref_tag_functions
    }

    fn type_check_functions(&self) -> &[TypeCheckFunction] {
        &self.type_check_functions
    }

    fn type_check_methods(&self) -> &[TypeCheckMethod] {
        &self.type_check_methods
    }

    fn constraint_libraries(&self) -> &[String] {
        &self.constraint_libraries
    }

    fn containers(&self) -> &[crate::model::file_analysis::Container] {
        &self.containers
    }

    fn column_keyed_verbs(&self) -> &[crate::build::plugin::ArgSlot] {
        &self.column_keyed_verbs
    }

    fn input_keys(&self) -> &[crate::build::plugin::InputKeys] {
        &self.input_keys
    }

    fn callback_contracts(&self) -> &[crate::build::plugin::CallbackContract] {
        &self.callback_contracts
    }

    fn class_names(&self) -> &[crate::model::class_names::ClassNames] {
        &self.class_names
    }


    fn checks(&self) -> &[crate::build::plugin::PluginCheck] {
        &self.checks
    }

    fn on_check(&self, check: &str, site: &CheckAnswers) -> Vec<PluginDiagnostic> {
        let site = match to_dynamic(site) {
            Ok(site) => site,
            Err(e) => {
                log::error!("plugin `{}`: on_check answers: {e}", self.id);
                return Vec::new();
            }
        };
        let warnings: Vec<PluginWarning> = self.call_list("on_check", (check.to_string(), site), Ok);
        let named = |w: PluginWarning| PluginDiagnostic {
            message: w.message,
            span: w.span,
            severity: w.severity,
            code: check.to_string(),
            plugin_id: self.id.clone(),
        };
        warnings.into_iter().map(named).collect()
    }

    fn meta_methods(&self) -> &[String] {
        &self.meta_methods
    }

    fn topic_route_dsl(&self) -> Option<crate::build::plugin::TopicRouteDsl> {
        self.topic_route_dsl.clone()
    }

    fn type_constraint_inner(
        &self,
        name: &str,
        params: &[ConstraintParam],
    ) -> Option<StatedType> {
        if !self.has_type_constraint_inner {
            return None;
        }
        let params_dyn = to_dynamic(params).ok()?;
        let out: Result<Dynamic, _> = self.engine.call_fn(
            &mut rhai::Scope::new(),
            &self.ast,
            "type_constraint_inner",
            (name.to_string(), params_dyn),
        );
        let v = match out {
            Ok(v) => v,
            Err(e) => {
                log::error!("plugin `{}`::type_constraint_inner failed: {}", self.id, e);
                return None;
            }
        };
        if v.is_unit() {
            return None;
        }
        match decode::<StatedType>(&v) {
            Ok(t) => Some(t),
            Err(e) => {
                log::error!(
                    "plugin `{}`::type_constraint_inner bad return: {}",
                    self.id,
                    e
                );
                None
            }
        }
    }

    fn patterns(&self) -> &[crate::build::plugin::PatternSpec] {
        &self.patterns
    }

    fn on_match(&self, pattern: &str, m: &crate::build::plugin::MatchContext) -> Vec<EmitAction> {
        if !self.has_on_match {
            return Vec::new();
        }
        match to_dynamic(m) {
            Ok(d) => self.dispatch_args("on_match", (pattern.to_string(), d)),
            Err(e) => {
                log::warn!("plugin `{}`: match ctx serialize: {}", self.id, e);
                Vec::new()
            }
        }
    }

    fn on_signature_help(&self, ctx: &SigHelpQueryContext) -> Option<PluginSigHelpAnswer> {
        if !self.has_on_signature_help { return None; }
        let d = to_dynamic(ctx).ok()?;
        self.call_opt_map("on_signature_help", d)
    }

    fn on_completion(&self, ctx: &CompletionQueryContext) -> Option<PluginCompletionAnswer> {
        if !self.has_on_completion { return None; }
        let d = to_dynamic(ctx).ok()?;
        self.call_opt_map("on_completion", d)
    }

    fn on_use(&self, ctx: &UseContext) -> Vec<EmitAction> {
        if !self.has_on_use {
            return Vec::new();
        }
        self.dispatch("on_use", Dynamic::from(ctx.clone()))
    }
}

// ---- Bundled plugins ----

/// Bundled Rhai script sources shipped with the binary. Third-party plugins
/// can be loaded from disk via `load_plugin_dir`.
const BUNDLED: &[(&str, &str)] = &[
    ("mojo-base", include_str!("../../../frameworks/mojo-base.rhai")),
    ("mojo-events", include_str!("../../../frameworks/mojo-events.rhai")),
    ("mojo-helpers", include_str!("../../../frameworks/mojo-helpers.rhai")),
    ("mojo-hooks", include_str!("../../../frameworks/mojo-hooks.rhai")),
    ("mojo-routes", include_str!("../../../frameworks/mojo-routes.rhai")),
    ("mojo-lite", include_str!("../../../frameworks/mojo-lite.rhai")),
    ("minion", include_str!("../../../frameworks/minion.rhai")),
    ("data-printer", include_str!("../../../frameworks/data-printer.rhai")),
    ("test-more", include_str!("../../../frameworks/test-more.rhai")),
    ("english", include_str!("../../../frameworks/english.rhai")),
    ("env", include_str!("../../../frameworks/env.rhai")),
    ("by-name", include_str!("../../../frameworks/by-name.rhai")),
    ("log4perl", include_str!("../../../frameworks/log4perl.rhai")),
    ("log-contextual", include_str!("../../../frameworks/log-contextual.rhai")),
    ("vars", include_str!("../../../frameworks/vars.rhai")),
    ("strict", include_str!("../../../frameworks/strict.rhai")),
    ("namespace-clean", include_str!("../../../frameworks/namespace-clean.rhai")),
    ("warnings", include_str!("../../../frameworks/warnings.rhai")),
    ("autobox", include_str!("../../../frameworks/autobox.rhai")),
    ("autovivification", include_str!("../../../frameworks/autovivification.rhai")),
    ("re", include_str!("../../../frameworks/re.rhai")),
    ("dbic-resultddl", include_str!("../../../frameworks/dbic-resultddl.rhai")),
    ("dbic", include_str!("../../../frameworks/dbic.rhai")),
    ("type-tiny", include_str!("../../../frameworks/type-tiny.rhai")),
    ("scalar-util", include_str!("../../../frameworks/scalar-util.rhai")),
    ("file-paths", include_str!("../../../frameworks/file-paths.rhai")),
    ("big-numbers", include_str!("../../../frameworks/big-numbers.rhai")),
    ("test2", include_str!("../../../frameworks/test2.rhai")),
    ("anyevent", include_str!("../../../frameworks/anyevent.rhai")),
    ("try-blocks", include_str!("../../../frameworks/try-blocks.rhai")),
    ("dancer", include_str!("../../../frameworks/dancer.rhai")),
    ("moo", include_str!("../../../frameworks/moo.rhai")),
    ("rex", include_str!("../../../frameworks/rex.rhai")),
    ("rex-commands", include_str!("../../../frameworks/rex-commands.rhai")),
    ("monkey-patch", include_str!("../../../frameworks/monkey-patch.rhai")),
    ("sub-install", include_str!("../../../frameworks/sub-install.rhai")),
    ("catalyst", include_str!("../../../frameworks/catalyst.rhai")),
    ("cpp-attributes", include_str!("../../../frameworks/cpp-attributes.rhai")),
];

/// The bundled plugins' `(id, source)` pairs, for checks over all of them.
#[cfg(test)]
pub fn bundled_sources() -> &'static [(&'static str, &'static str)] {
    BUNDLED
}

/// One bundled plugin by id — for registries composed from a custom
/// plugin PLUS a bundled manifest carrier (e.g. a kit-plugin test that
/// needs moo.rhai's `framework_mode_makers()` for `use Moo` to grant
/// framework mode, exactly as the full default registry would).
#[cfg(test)]
pub fn load_bundled_plugin(id: &str, engine: Arc<Engine>) -> Option<Box<dyn FrameworkPlugin>> {
    let (_, src) = BUNDLED.iter().find(|(pid, _)| *pid == id)?;
    match RhaiPlugin::from_source(src, engine) {
        Ok(p) => Some(Box::new(p)),
        Err(e) => {
            log::error!("bundled plugin `{}` failed to load: {}", id, e);
            None
        }
    }
}

/// The plugin `source` is, or `None` when it is for another language this
/// build serves.
fn load_for(source: &str, language: &str, engine: Arc<Engine>) -> Result<Option<RhaiPlugin>, String> {
    let script = Script::compile(source, engine)?;
    Ok(match script.is_for(language)? {
        true => Some(RhaiPlugin::read(script)?),
        false => None,
    })
}

/// The bundled plugins written for `language`.
pub fn load_bundled(language: &str, engine: Arc<Engine>) -> Vec<Box<dyn FrameworkPlugin>> {
    let mut out: Vec<Box<dyn FrameworkPlugin>> = Vec::new();
    for (id, src) in BUNDLED {
        // A bundled plugin's language may be one this build leaves out.
        let loaded = Script::compile(src, engine.clone())
            .and_then(|s| (s.language == language).then(|| RhaiPlugin::read(s)).transpose());
        match loaded {
            Ok(Some(p)) => {
                log::info!("loaded bundled plugin `{}`", id);
                out.push(Box::new(p));
            }
            Ok(None) => {}
            Err(e) => {
                log::error!("bundled plugin `{}` failed to load: {}", id, e);
            }
        }
    }
    out
}

/// The workspace root, pinned from the SAME value the LSP/CLI hands
/// `ModuleIndex::set_workspace_root` — so repo-local plugin discovery and
/// the per-project SQLite cache agree on what "the project" is. If they
/// were derived independently (e.g. a cwd ancestor-walk), a plugin set
/// loaded against one root could invalidate a cache keyed on another.
static WORKSPACE_ROOT: std::sync::RwLock<Option<std::path::PathBuf>> =
    std::sync::RwLock::new(None);

/// Record the workspace root for repo-local plugin discovery — the same
/// value handed to the module index; `None` clears it (no project root →
/// no repo-local plugins). Call this before the first `build()` so the
/// process-wide registry sees it.
pub fn set_workspace_root(root: Option<&crate::util::canonical_path::WorkspaceRoot>) {
    let path = root.map(|r| r.dir().to_path_buf());
    if let Ok(mut guard) = WORKSPACE_ROOT.write() {
        *guard = path;
    }
}

/// The workspace root as `set_workspace_root` recorded it — what a
/// language naming modules by path falls back to.
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub fn workspace_root() -> Option<std::path::PathBuf> {
    WORKSPACE_ROOT.read().ok().and_then(|g| g.clone())
}

/// Directories to load user `.rhai` plugins from, in priority order.
///
/// 1. `$PERL_LSP_PLUGIN_DIR` — explicit global opt-in (a power user's
///    personal plugin collection), honored whenever it points at a dir.
/// 2. `<workspace-root>/.perl-lsp/` — a project shipping plugins for its
///    own kits, with zero global config. The root is the `WorkspaceRoot`
///    minted from `initialize` (or the CLI's root arg), the value the
///    SQLite cache is keyed on — pinned here, never re-derived, so the
///    fingerprint that invalidates the cache and the plugins actually
///    loaded stay in lockstep. With no root set (single-file CLI modes),
///    falls back to `./.perl-lsp` so running inside a project still works.
///
/// Both the loader and the cache fingerprint call this, so "what gets
/// loaded" and "what invalidates the cache" can't drift apart.
pub fn plugin_search_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = crate::util::settings::Host::PluginDir.value() {
        let p = std::path::PathBuf::from(dir);
        if p.is_dir() {
            dirs.push(p);
        }
    }
    let root = WORKSPACE_ROOT
        .read()
        .ok()
        .and_then(|g| g.clone())
        .or_else(|| std::env::current_dir().ok());
    if let Some(root) = root {
        let repo = root.join(".perl-lsp");
        if repo.is_dir() && !dirs.contains(&repo) {
            dirs.push(repo);
        }
    }
    dirs
}

/// Stable hash of the plugin set the next `build()` will load. Used by the
/// SQLite module cache to invalidate stored FileAnalysis blobs when the
/// plugins that produced them have changed — without this, editing a
/// `.rhai` and restarting the LSP serves stale cross-file analyses.
///
/// Inputs:
///   * Every bundled plugin's `(id, source)` pair — catches binary
///     rebuilds whose only change was a `frameworks/*.rhai` edit.
///   * Every `.rhai` file in each `plugin_search_dirs()` entry, with its
///     path — catches user-plugin add / remove / rename / edit across
///     LSP restarts, whether the plugin lives in `$PERL_LSP_PLUGIN_DIR`
///     or a repo-local `.perl-lsp/`.
///   * The build budgets in force: a hook that ran out of operations left
///     its emissions out, so a run that allows more must build again.
///
/// Read-only: no compile, no side effects, no log spam. Fails open
/// (returns the bundled-only hash) if a dir can't be read, matching
/// the rest of the loader's silently-tolerant behavior.
pub fn plugin_fingerprint() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();

    // A host that speaks another API reads the same plugins differently.
    crate::build::plugin::PLUGIN_API.hash(&mut hasher);
    crate::util::settings::build_budgets_in_force().hash(&mut hasher);
    for (id, src) in BUNDLED {
        id.hash(&mut hasher);
        src.hash(&mut hasher);
    }

    for path in plugin_search_dirs() {
        // Sort entries by path so the hash is independent of readdir order.
        let mut entries: Vec<std::path::PathBuf> = match std::fs::read_dir(&path) {
            Ok(read) => read
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("rhai"))
                .collect(),
            Err(_) => Vec::new(),
        };
        entries.sort();
        for p in entries {
            // Path is part of the hash so a rename invalidates.
            p.to_string_lossy().hash(&mut hasher);
            if let Ok(src) = std::fs::read_to_string(&p) {
                src.hash(&mut hasher);
            }
        }
    }

    format!("{:016x}", hasher.finish())
}

/// The on-disk `.rhai` files the next `plugin_registry()` build
/// would load, sorted — the registry cache's identity key. Paths only, no
/// content reads: the registry never hot-reloads an edited plugin within a
/// process (that has always required a restart), so content is not part of
/// this identity; what CAN legitimately change mid-process is the search
/// path itself, when `initialize` delivers a workspace root and repo-local
/// `.perl-lsp/` discovery kicks in. Cheap enough to call per build.
pub fn plugin_source_paths() -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for dir in plugin_search_dirs() {
        if let Ok(read) = std::fs::read_dir(&dir) {
            out.extend(
                read.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("rhai")),
            );
        }
    }
    out.sort();
    out
}

/// Load every `.rhai` in `dir` written for `language`. Returns the plugins
/// that loaded and one line per file refused (path and reason), for the
/// registry to keep; a plugin for another language this build serves is
/// neither.
pub fn load_plugin_dir(
    dir: &std::path::Path,
    language: &str,
    engine: Arc<Engine>,
) -> (Vec<Box<dyn FrameworkPlugin>>, Vec<String>) {
    let mut out: Vec<Box<dyn FrameworkPlugin>> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return (out, refused),
    };
    // By name: of two plugins listing one check, the first is kept.
    let mut paths: Vec<_> = read.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|s| s.to_str()) != Some("rhai") {
            continue;
        }
        let source = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                log::error!("plugin {}: read: {}", path.display(), e);
                refused.push(format!("{}: read: {}", path.display(), e));
                continue;
            }
        };
        let loaded = load_for(&source, language, engine.clone()).and_then(|p| {
            // Only a project's own: the bundled ones are checked by our
            // tests and compiled side by side (`warm_pattern_queries`).
            p.map(|p| crate::build::builder::pattern_dispatch::patterns_compile(p.id(), p.patterns()).map(|()| p)).transpose()
        });
        match loaded {
            Ok(Some(p)) => {
                log::info!("loaded plugin {} from {}", p.id(), path.display());
                out.push(Box::new(p));
            }
            Ok(None) => log::info!("plugin {} is for another language", path.display()),
            Err(e) => {
                log::error!("plugin {}: {}", path.display(), e);
                refused.push(format!("{}: {}", path.display(), e));
            }
        }
    }
    (out, refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cst::KnownText;
    use crate::model::file_analysis::Span;
    use tree_sitter::Point;

    fn sp(r1: usize, c1: usize, r2: usize, c2: usize) -> Span {
        Span { start: Point::new(r1, c1), end: Point::new(r2, c2) }
    }

    /// Bare capture for hand-built `MatchContext`s — text + span only,
    /// projections filled by struct-update at the call site.
    fn mcap(text: &str, span: Span) -> crate::build::plugin::CaptureData {
        crate::build::plugin::CaptureData {
            text: text.into(),
            span,
            string_value: None,
            string_values: Vec::new(),
            content_span: None,
            value_shape: None,
            sub_params: Vec::new(),
            list: Vec::new(),
            is_package_receiver: None,
            args: Default::default(),
            elements: Vec::new(),
            call_args: Default::default(),
            ref_sub_name: None,
            call_name: None,
        }
    }

    fn one(d: crate::build::plugin::CaptureData) -> crate::build::plugin::CaptureValue {
        crate::build::plugin::CaptureValue::One(Box::new(d))
    }

    #[test]
    fn minimal_plugin_loads_and_dispatches() {
        use crate::build::plugin::MatchContext;

        let src = r#"
            fn id() { "demo" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [ #{ UsesModule: "Demo" } ] }
            fn patterns() {
                [
                    #{
                        name: "greet_call",
                        query: "(function_call_expression) @call",
                    }
                ]
            }
            fn on_match(pattern, m) {
                if pattern == "greet_call" {
                    return [
                        #{
                            Method: #{
                                name: "hello",
                                span: m.span,
                                selection_span: m.span,
                                params: [],
                                is_method: true,
                                return_type: (),
                                doc: (),
                            }
                        }
                    ];
                }
                []
            }
        "#;

        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        assert_eq!(plugin.id(), "demo");
        assert_eq!(plugin.triggers().len(), 1);
        assert!(plugin.patterns().iter().any(|p| p.name == "greet_call"));

        let mut captures = std::collections::HashMap::new();
        captures.insert("call".to_string(), one(mcap("greet('x')", sp(0, 0, 0, 10))));
        let m = MatchContext {
            pattern: "greet_call".into(),
            span: sp(0, 0, 0, 10),
            package: Some("Demo::App".into()),
            package_span: None,
            package_parents: vec![],
            package_uses: vec!["Demo".into()],
            captures,
        };

        let emissions = plugin.on_match("greet_call", &m);
        assert_eq!(emissions.len(), 1);
        match &emissions[0] {
            EmitAction::Method { name, is_method, .. } => {
                assert_eq!(name, "hello");
                assert!(*is_method);
            }
            other => panic!("unexpected emission: {:?}", other),
        }
    }

    #[test]
    fn plugin_fingerprint_invariants() {
        // Two contracts in one test (env var is process-global, so
        // splitting these into parallel-safe tests would race):
        //
        //   1. Stability — identical inputs must produce identical
        //      hashes, otherwise we'd nuke the SQLite cache on every
        //      LSP startup.
        //   2. Sensitivity — editing a `.rhai` in the user plugin dir
        //      must change the fingerprint, so the cache invalidates
        //      on the next LSP restart and the author can QA their
        //      changes. So must raising a build budget.
        let dir = std::env::temp_dir().join(format!(
            "perl-lsp-fp-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let plugin_path = dir.join("test.rhai");

        let saved = std::env::var("PERL_LSP_PLUGIN_DIR").ok();
        std::env::set_var("PERL_LSP_PLUGIN_DIR", &dir);

        std::fs::write(&plugin_path, r#"fn id() { "v1" } fn triggers() { [] }"#).unwrap();
        let v1a = plugin_fingerprint();
        let v1b = plugin_fingerprint();

        std::fs::write(&plugin_path, r#"fn id() { "v2" } fn triggers() { [] }"#).unwrap();
        let v2 = plugin_fingerprint();

        let limit = crate::util::settings::BuildBudget::PluginOperations.name();
        std::env::set_var(limit, "1");
        let lowered = plugin_fingerprint();
        std::env::set_var(limit, "2000000");
        let raised = plugin_fingerprint();
        std::env::remove_var(limit);

        // Restore env BEFORE asserting so a panic doesn't leak the override.
        match saved {
            Some(v) => std::env::set_var("PERL_LSP_PLUGIN_DIR", v),
            None => std::env::remove_var("PERL_LSP_PLUGIN_DIR"),
        }
        let _ = std::fs::remove_file(&plugin_path);
        let _ = std::fs::remove_dir(&dir);

        assert!(!v1a.is_empty(), "fingerprint should never be empty");
        assert_eq!(v1a, v1b, "fingerprint must be deterministic");
        assert_ne!(v1a, v2, "fingerprint must change when a user plugin's source changes");
        assert_eq!(v2, lowered, "a limit under stock is stock, so it keys the same store");
        assert_ne!(v2, raised, "a raised limit can record more, so it keys another");
    }

    #[test]
    fn bundled_script_compiles() {
        // Diagnostic: if load_bundled drops ANY script due to a compile
        // error, surface the real error instead of the opaque
        // "not found" failure later. Each bundled script is exercised.
        let engine = Arc::new(make_engine());
        for (id, src) in [
            ("mojo-events", include_str!("../../../frameworks/mojo-events.rhai")),
            ("mojo-helpers", include_str!("../../../frameworks/mojo-helpers.rhai")),
            ("mojo-hooks", include_str!("../../../frameworks/mojo-hooks.rhai")),
            ("mojo-routes", include_str!("../../../frameworks/mojo-routes.rhai")),
            ("mojo-lite", include_str!("../../../frameworks/mojo-lite.rhai")),
            ("minion", include_str!("../../../frameworks/minion.rhai")),
            ("data-printer", include_str!("../../../frameworks/data-printer.rhai")),
            ("test-more", include_str!("../../../frameworks/test-more.rhai")),
            ("english", include_str!("../../../frameworks/english.rhai")),
            ("env", include_str!("../../../frameworks/env.rhai")),
            ("log4perl", include_str!("../../../frameworks/log4perl.rhai")),
            ("vars", include_str!("../../../frameworks/vars.rhai")),
            ("strict", include_str!("../../../frameworks/strict.rhai")),
            ("namespace-clean", include_str!("../../../frameworks/namespace-clean.rhai")),
            ("warnings", include_str!("../../../frameworks/warnings.rhai")),
            ("autobox", include_str!("../../../frameworks/autobox.rhai")),
            ("autovivification", include_str!("../../../frameworks/autovivification.rhai")),
            ("re", include_str!("../../../frameworks/re.rhai")),
    ("autobox", include_str!("../../../frameworks/autobox.rhai")),
    ("autovivification", include_str!("../../../frameworks/autovivification.rhai")),
            ("dbic-resultddl", include_str!("../../../frameworks/dbic-resultddl.rhai")),
            ("dbic", include_str!("../../../frameworks/dbic.rhai")),
            ("type-tiny", include_str!("../../../frameworks/type-tiny.rhai")),
            ("scalar-util", include_str!("../../../frameworks/scalar-util.rhai")),
            ("file-paths", include_str!("../../../frameworks/file-paths.rhai")),
            ("big-numbers", include_str!("../../../frameworks/big-numbers.rhai")),
            ("test2", include_str!("../../../frameworks/test2.rhai")),
            ("anyevent", include_str!("../../../frameworks/anyevent.rhai")),
            ("try-blocks", include_str!("../../../frameworks/try-blocks.rhai")),
            ("dancer", include_str!("../../../frameworks/dancer.rhai")),
            ("moo", include_str!("../../../frameworks/moo.rhai")),
            ("catalyst", include_str!("../../../frameworks/catalyst.rhai")),
            ("cpp-attributes", include_str!("../../../frameworks/cpp-attributes.rhai")),
        ] {
            RhaiPlugin::from_source(src, engine.clone())
                .unwrap_or_else(|e| panic!("{}.rhai failed to compile: {e}", id));
        }
    }

    #[test]
    fn bundled_mojo_events_loads_and_emits() {
        use crate::build::plugin::{CaptureData, CaptureValue, MatchContext};
        use crate::model::file_analysis::{HandlerOwner, ReceiverOwner};

        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "mojo-events")
            .expect("mojo-events is bundled");

        // mojo-events rides the query-declared capture seam: it must
        // declare a pattern manifest and answer on_match with the
        // dispatch-call + handler + namespace emissions.
        assert!(
            plugin.patterns().iter().any(|p| p.name == "event_call"),
            "mojo-events should declare the event_call pattern"
        );

        let cap = mcap;

        let evt_span = sp(3, 15, 3, 23);
        let cb_span = sp(3, 25, 3, 40);
        let mut captures = std::collections::HashMap::new();
        captures.insert(
            "verb".to_string(),
            CaptureValue::One(Box::new(cap("on", sp(3, 10, 3, 12)))),
        );
        captures.insert(
            "recv".to_string(),
            CaptureValue::One(Box::new(cap("$self", sp(3, 4, 3, 9)))),
        );
        captures.insert(
            "event".to_string(),
            CaptureValue::One(Box::new(CaptureData {
                string_values: vec![KnownText::stated("connect".into())],
                ..cap("'connect'", evt_span)
            })),
        );
        captures.insert(
            "callback".to_string(),
            CaptureValue::One(Box::new(cap("sub { ... }", cb_span))),
        );
        let m = MatchContext {
            pattern: "event_call".into(),
            span: sp(3, 4, 3, 45),
            package: Some("My::Emitter".into()),
            package_span: None,
            package_parents: vec!["Mojo::EventEmitter".into()],
            package_uses: vec![],
            captures,
        };

        let emissions = plugin.on_match("event_call", &m);
        // DispatchCall (ref) + Handler (def); the callback has no params,
        // so no first param holds the emitter.
        assert_eq!(emissions.len(), 2, "dispatch call + handler; got: {:?}", emissions);

        let receiver = HandlerOwner::Receiver(Box::new(ReceiverOwner { at: sp(3, 4, 3, 9), class: None }));
        let has_dispatch = emissions.iter().any(|e| {
            matches!(e, EmitAction::DispatchCall { name, dispatcher, owner, .. }
                if name == "connect" && dispatcher == "on" && *owner == receiver)
        });
        assert!(has_dispatch, "missing receiver-owned DispatchCall for 'connect' via ->on");

        let has_handler = emissions.iter().any(|e| {
            matches!(e, EmitAction::Handler { name, owner, .. } if name == "connect" && *owner == receiver)
        });
        assert!(has_handler, "missing receiver-owned Handler symbol for 'connect'");
    }

    #[test]
    fn bundled_dbic_resultddl_synthesizes_accessors() {
        use crate::build::plugin::MatchContext;

        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "dbic-resultddl")
            .expect("dbic-resultddl is bundled");
        assert!(
            plugin.patterns().iter().any(|p| p.name == "ddl_decl"),
            "dbic-resultddl should declare the ddl_decl pattern"
        );

        // `col text => text;` and `has_many searches => {...};` each install
        // an accessor named by the (autoquoted) first arg.
        let cases = [("col", "text"), ("has_many", "searches"), ("belongs_to", "product")];
        for (func, accessor) in cases {
            let name_span = sp(1, 4, 1, 8);
            let mut captures = std::collections::HashMap::new();
            captures.insert("verb".to_string(), one(mcap(func, sp(1, 0, 1, 3))));
            captures.insert(
                "name".to_string(),
                one(crate::build::plugin::CaptureData {
                    string_values: vec![KnownText::stated(accessor.into())],
                    ..mcap(accessor, name_span)
                }),
            );
            let m = MatchContext {
                pattern: "ddl_decl".into(),
                span: sp(1, 0, 1, 20),
                package: Some("My::Schema::Result::Thing".into()),
                package_span: None,
                package_parents: vec![],
                package_uses: vec!["DBIx::Class::ResultDDL".into()],
                captures,
            };

            let emissions = plugin.on_match("ddl_decl", &m);
            let has_method = emissions.iter().any(|e| {
                matches!(e, EmitAction::Method { name, is_method, .. }
                    if name == accessor && *is_method)
            });
            assert!(has_method,
                "{func} '{accessor}' should synthesize an accessor Method; got: {emissions:?}");
        }
    }

    #[test]
    fn dbic_resultddl_skips_dynamic_name() {
        use crate::build::plugin::MatchContext;

        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled.into_iter().find(|p| p.id() == "dbic-resultddl").unwrap();

        // Dynamic column name (`col $field => ...`) — no fold, nothing to
        // synthesize. (The non-DSL-verb case — `table 'embeddings';` — is
        // filtered by the PATTERN now, pinned by its expects.)
        let mut captures = std::collections::HashMap::new();
        captures.insert("verb".to_string(), one(mcap("col", sp(1, 0, 1, 3))));
        captures.insert("name".to_string(), one(mcap("$field", sp(1, 4, 1, 10))));
        let m = MatchContext {
            pattern: "ddl_decl".into(),
            span: sp(1, 0, 1, 20),
            package: Some("My::Schema::Result::Thing".into()),
            package_span: None,
            package_parents: vec![],
            package_uses: vec!["DBIx::Class::ResultDDL".into()],
            captures,
        };
        assert!(plugin.on_match("ddl_decl", &m).is_empty(),
            "dynamic col name must be skipped");
    }

    #[test]
    fn mojo_events_skips_dynamic_event_name() {
        use crate::build::plugin::MatchContext;

        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "mojo-events")
            .unwrap();

        // Dynamic name — no `str` fold on the event capture, so the
        // plugin must decline (references still see it, rename skips it).
        let mut captures = std::collections::HashMap::new();
        captures.insert("verb".to_string(), one(mcap("on", sp(0, 7, 0, 9))));
        captures.insert("recv".to_string(), one(mcap("$self", sp(0, 0, 0, 5))));
        captures.insert("event".to_string(), one(mcap("$name", sp(0, 10, 0, 15))));
        captures.insert("callback".to_string(), one(mcap("sub {}", sp(0, 17, 0, 23))));
        let m = MatchContext {
            pattern: "event_call".into(),
            span: sp(0, 0, 0, 25),
            package: Some("Foo".into()),
            package_span: None,
            package_parents: vec!["Mojo::EventEmitter".into()],
            package_uses: vec![],
            captures,
        };

        let emissions = plugin.on_match("event_call", &m);
        assert!(emissions.is_empty(), "dynamic name must not emit");
    }

    /// A dispatch on a plain function call (`enabled('x')`) has no receiver,
    /// and its emission names none.
    #[test]
    fn a_function_call_dispatch_names_no_receiver() {
        use crate::build::plugin::MatchContext;
        let src = r#"
            fn id() { "demo-flags" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [] }
            fn on_match(name, m) {
                [ #{ DispatchCall: #{ name: "x", dispatcher: "enabled",
                     owner: #{ Class: "Flags" }, span: m.captures.name.span } } ]
            }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        let mut captures = std::collections::HashMap::new();
        captures.insert("name".to_string(), one(mcap("'x'", sp(0, 8, 0, 11))));
        let m = MatchContext {
            pattern: "flag".into(),
            span: sp(0, 0, 0, 12),
            package: None,
            package_span: None,
            package_parents: vec![],
            package_uses: vec![],
            captures,
        };
        let emissions = plugin.on_match("flag", &m);
        assert!(
            matches!(emissions.as_slice(), [crate::build::plugin::EmitAction::DispatchCall { .. }]),
            "got {emissions:?}"
        );
    }

    /// A manifest may state how a call ends without stating what it returns.
    #[test]
    fn rhai_override_states_ends_alone() {
        let src = r#"
            fn id() { "demo-ends" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [] }
            fn overrides() {
                [
                    #{
                        target: #{ Method: #{ class: "Mojo::Exception", name: "throw" } },
                        ends: ["unwinds"],
                        reason: "throws its invocant",
                    }
                ]
            }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        let ovs = plugin.overrides();
        assert_eq!(ovs.len(), 1);
        assert_eq!(ovs[0].returns, None);
        assert_eq!(ovs[0].ends, Some(vec![crate::build::plugin::OverrideEnds::Unwinds]));
    }

    #[test]
    fn rhai_overrides_function_is_read_at_compile_time() {
        // A plugin that defines a top-level `overrides()` function:
        // the host reads it once at load and exposes the list via
        // FrameworkPlugin::overrides — no runtime call cost. This
        // pins the static-manifest contract; if a future refactor
        // moves overrides() to a per-build hook, this test breaks
        // and forces a rethink.
        let src = r#"
            fn id() { "demo-overrides" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [] }
            fn overrides() {
                [
                    #{
                        target: #{ Method: #{ class: "Foo", name: "bar" } },
                        returns: "Foo->new",
                        reason: "test",
                    }
                ]
            }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        let ovs = plugin.overrides();
        assert_eq!(ovs.len(), 1);
        match &ovs[0].target {
            crate::build::plugin::OverrideTarget::Method { class, name } => {
                assert_eq!(class, "Foo");
                assert_eq!(name, "bar");
            }
            other => panic!("expected Method target, got {:?}", other),
        }
        assert_eq!(ovs[0].returns.as_ref().map(|c| c.text()), Some("Foo->new"));
        assert_eq!(ovs[0].reason, "test");
    }

    #[test]
    fn a_script_nests_a_type_and_cannot_read_into_it() {
        let engine = make_engine();
        let list: Dynamic = engine.eval(r#"type_list(type_class("Foo"))"#).expect("nests");
        assert_eq!(decode::<StatedType>(&list).ok(), Some(StatedType::list_of(StatedType::class("Foo"), ListForm::Ref)));
        assert!(engine.eval::<Dynamic>(r#"type_class("Foo").ClassName"#).is_err());
    }

    #[test]
    fn rhai_attribute_macros_read_at_compile_time_and_unioned() {
        // A plugin declaring `attribute_macros()` exposes the manifest via
        // FrameworkPlugin::attribute_macros (read once at load, like
        // overrides/dispatch_verbs), and a registry collapses the union into
        // the name→signal map the pack analyze path looks tokens up in.
        let src = r#"
            fn id() { "demo-attrs" }
            fn api() { 2 }
            fn language() { "cpp" }
            fn triggers() { [] }
            fn attribute_macros() {
                [
                    #{ name: "MY_EXPORT", signal: "exported" },
                    #{ name: "MY_DEPRECATED", signal: "deprecated" },
                ]
            }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        let macros = plugin.attribute_macros();
        assert_eq!(macros.len(), 2);
        assert_eq!(macros[0].name, "MY_EXPORT");
        assert_eq!(macros[0].signal, "exported");

        let mut reg = crate::build::plugin::PluginRegistry::new();
        reg.register(Box::new(plugin));
        let signals = reg.attribute_macro_signals();
        assert_eq!(signals.get("MY_EXPORT").map(String::as_str), Some("exported"));
        assert_eq!(signals.get("MY_DEPRECATED").map(String::as_str), Some("deprecated"));
        assert_eq!(signals.get("UNKNOWN"), None);
    }

    #[test]
    fn bundled_cpp_attributes_declares_qt_exports() {
        // The bundled cpp-attributes plugin is the C++ vocabulary: Qt export
        // macros signal "exported", deprecation macros "deprecated".
        let engine = Arc::new(make_engine());
        let bundled = load_bundled("cpp", engine);
        let plugin = bundled
            .iter()
            .find(|p| p.id() == "cpp-attributes")
            .expect("cpp-attributes is bundled");
        let macros = plugin.attribute_macros();
        let signal = |name: &str| macros.iter().find(|m| m.name == name).map(|m| m.signal.as_str());
        assert_eq!(signal("Q_CORE_EXPORT"), Some("exported"));
        assert_eq!(signal("Q_DECL_IMPORT"), Some("exported"));
        assert_eq!(signal("Q_DEPRECATED"), Some("deprecated"));
    }

    #[test]
    fn rhai_overrides_missing_function_yields_empty() {
        // Plugins without an `overrides()` function must still load.
        // The default registry uses this default for every plugin
        // that doesn't ship overrides — silent absence, not error.
        let src = r#"
            fn id() { "no-overrides" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [] }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).expect("compiles");
        assert!(plugin.overrides().is_empty());
    }

    #[test]
    fn catalyst_plugin_loads_and_has_overrides() {
        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "catalyst")
            .expect("catalyst plugin is bundled");

        // Static overrides manifest must declare at least req/res/stash.
        let ovs = plugin.overrides();
        assert!(!ovs.is_empty(), "catalyst must ship return-type overrides");

        let has_req = ovs.iter().any(|o| {
            matches!(&o.target, crate::build::plugin::OverrideTarget::Method { class, name }
                if class == "Catalyst" && name == "req")
                && o.returns.as_ref().map(|c| c.text()) == Some("Catalyst::Request->new")
        });
        assert!(has_req, "missing req → Catalyst::Request override");

        let has_res = ovs.iter().any(|o| {
            matches!(&o.target, crate::build::plugin::OverrideTarget::Method { class, name }
                if class == "Catalyst" && name == "res")
                && o.returns.as_ref().map(|c| c.text()) == Some("Catalyst::Response->new")
        });
        assert!(has_res, "missing res → Catalyst::Response override");

        let has_stash = ovs.iter().any(|o| {
            matches!(&o.target, crate::build::plugin::OverrideTarget::Method { class, name }
                if class == "Catalyst" && name == "stash")
                && o.returns.as_ref().map(|c| c.text()) == Some("\\%Catalyst::stash")
        });
        assert!(has_stash, "missing stash → HashRef override");

        let has_log = ovs.iter().any(|o| {
            matches!(&o.target, crate::build::plugin::OverrideTarget::Method { class, name }
                if class == "Catalyst" && name == "log")
                && o.returns.as_ref().map(|c| c.text()) == Some("Catalyst::Log->new")
        });
        assert!(has_log, "missing log → Catalyst::Log override");
    }

    /// Hand-built `context_call` MatchContext for the catalyst plugin:
    /// verb + receiver + a folded target string. The receiver's class is
    /// the gate's, settled at query time.
    fn catalyst_match(
        verb: &str,
        target: &str,
        target_span: Span,
    ) -> crate::build::plugin::MatchContext {
        let mut captures = std::collections::HashMap::new();
        captures.insert("verb".to_string(), one(mcap(verb, sp(0, 4, 0, 9))));
        captures.insert("recv".to_string(), one(mcap("$c", sp(0, 0, 0, 2))));
        captures.insert(
            "target".to_string(),
            one(crate::build::plugin::CaptureData {
                string_values: vec![KnownText::stated(target.into())],
                content_span: Some(target_span),
                ..mcap(&format!("'{target}'"), target_span)
            }),
        );
        crate::build::plugin::MatchContext {
            pattern: "context_call".into(),
            span: sp(0, 0, 0, 30),
            package: Some("MyApp::Controller::Root".into()),
            package_span: None,
            package_parents: vec!["Catalyst::Controller".into()],
            package_uses: vec![],
            captures,
        }
    }

    #[test]
    fn catalyst_model_call_emits_method_call_ref() {
        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "catalyst")
            .expect("catalyst is bundled");

        let m = catalyst_match("model", "Foo", sp(5, 20, 5, 23));
        let emissions = plugin.on_match("context_call", &m);
        // A MethodCallRef pointing at Foo::new (the component class).
        let has_ref = emissions.iter().any(|e| {
            matches!(e, EmitAction::MethodCallRef { method_name, receiver: crate::build::plugin::CallReceiver::Class(class), .. }
                if method_name == "new" && class == "Foo")
        });
        assert!(has_ref,
            "model('Foo') must emit MethodCallRef into class Foo; got: {:?}", emissions);
    }

    #[test]
    fn catalyst_forward_emits_dispatch_call() {
        let engine = Arc::new(make_engine());
        let bundled = load_bundled(PERL_LANGUAGE, engine);
        let plugin = bundled
            .into_iter()
            .find(|p| p.id() == "catalyst")
            .expect("catalyst is bundled");

        let m = catalyst_match("forward", "/Root/index", sp(7, 20, 7, 38));
        let emissions = plugin.on_match("context_call", &m);
        let has_dispatch = emissions.iter().any(|e| {
            matches!(e, EmitAction::DispatchCall { name, dispatcher, .. }
                if name == "/Root/index" && dispatcher == "forward")
        });
        assert!(has_dispatch,
            "forward('/Root/index') must emit DispatchCall; got: {:?}", emissions);
    }

    #[test]
    fn non_matching_on_match_returns_empty() {
        use crate::build::plugin::MatchContext;

        let src = r#"
            fn id() { "demo2" }
            fn api() { 2 }
            fn language() { "perl" }
            fn triggers() { [ #{ Always: () } ] }
            fn patterns() {
                [ #{ name: "wanted_call", query: "(function_call_expression) @call" } ]
            }
            fn on_match(pattern, m) {
                if pattern == "wanted_call" { return [#{ PackageParent: #{ "package": "A", parent: "B" } }]; }
                []
            }
        "#;
        let engine = Arc::new(make_engine());
        let plugin = RhaiPlugin::from_source(src, engine).unwrap();

        let mut captures = std::collections::HashMap::new();
        captures.insert("call".to_string(), one(mcap("f()", sp(0, 0, 0, 3))));
        let m = MatchContext {
            pattern: "other_call".into(),
            span: sp(0, 0, 0, 3),
            package: None,
            package_span: None,
            package_parents: vec![],
            package_uses: vec![],
            captures,
        };
        assert!(plugin.on_match("other_call", &m).is_empty());
    }
}
