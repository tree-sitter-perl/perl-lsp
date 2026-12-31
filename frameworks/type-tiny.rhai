// type-tiny: the Type::Tiny / Types::Standard constraint vocabulary used in
// `isa` (`has minion => (isa => InstanceOf['GenericCo::Minion'])`).
//
// A constraint constructor (`InstanceOf[...]`) is a *value* — a Type::Tiny
// object — not a class. The core types its call expression as
// `TypeConstraintOf(inner)` and an `isa => …` projects the inner (the
// constrained type) onto the accessor. This plugin owns the vocabulary:
// which names are constraints, and how each folds its params into the inner
// type. The core does the node-walking (rule #1) and hands over a flat param
// list; arity lives here.
//
// Scope: the "first string param is a class" shape — InstanceOf and its role
// twin ConsumerOf — plus `Maybe[T]`, a passthrough wrapper whose param is
// itself a constructor. That unlocks `$self->attr->method` chains where attr
// is `isa => InstanceOf['X']` or `isa => Maybe[InstanceOf['X']]`.
//
// Import scoping (docs/adr/type-constraints.md): when a package does `use Types::Standard
// qw/Str Int/`, those names become known via an Import action — suppressing
// unresolved-function diagnostics for explicitly imported type constants.
// `-all` / `:all` / bare use → full vocab emitted.  `GenericCo::Types` and
// other Type::Library re-exporters ride the same seam via their own plugin's
// `on_use` emitting `SyntheticUse "Types::Standard"`.

fn id() { "type-tiny" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name); the triggers gate only the
// patterns, which read a type library's own declarations.
fn triggers() {
    [ #{ UsesModule: "Type::Library" }, #{ UsesModule: "Type::Utils" } ]
}

// Type::Utils' `extends 'Types::Standard'` copies the types of the libraries
// it names into this one. The package does not inherit from them: a sub of
// theirs is no method of it.
fn class_names() {
    [#{ at: #{ "call": #{ target: #{ Sub: #{ "package": "Type::Utils", name: "extends" } }, place: #{ any: true } } },
        inherits: false }]
}

// A type library's declarations, so a consumer's `is_X($v)` reads the X the
// library declares. Type::Library's `add_type(name => X, parent => P, …)` (on
// any receiver: `$meta`, `__PACKAGE__`, `__PACKAGE__->meta` — the
// `UsesModule` trigger is the gate) and Type::Utils' `declare X, as P, …`.
// X constrains no more than P does as far as a type can say: a constraint's
// own `where` refines a value no `InferredType` can follow, so X answers P's
// constraint value.
fn patterns() {
    [
        #{
            name: "add_type",
            query: `
(method_call_expression
  method: (_) @verb
  arguments: (_) @args
  (#eq? @verb "add_type"))
`,
            bind_args: #{ of: "args", names: #{ first: #{ from_start: 0 } } },
            projections: #{ args: ["args"], first: ["elements"] },
            expect: [
                #{ src: "__PACKAGE__->add_type(name => Foo, parent => Str);", matches: 1 },
                #{ src: "$meta->add_type({ name => 'Foo', parent => Int });", matches: 1 },
                #{ src: "$meta->add_type;", matches: 0 },
            ],
        },
        #{
            name: "declare",
            // `as P, where {…}` passes its args as a list; `as InstanceOf[…]`
            // passes the one call bare. `parent` flattens either, so its
            // first arg is P.
            query: `
([
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args)
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args)
]
(#eq? @verb "declare"))
`,
            bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 }, spec: #{ from_start: 1 } } },
            projections: #{ name: ["str"], spec: ["call_name", "call_args"] },
            expect: [
                #{ src: "declare Foo, as Str, where { 1 };", matches: 1 },
                #{ src: "declare 'Foo', as InstanceOf['X'];", matches: 1 },
                #{ src: "declare(\"Foo\", as(Str));", matches: 1 },
                // The query finds every `declare`; `on_match` keeps the ones
                // whose second argument is an `as(...)` call.
                #{ src: "declare Foo;", matches: 1 },
                #{ src: "declare Foo, where { 1 };", matches: 1 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let pkg = m["package"];
    if pkg == () { return []; }
    if pattern == "add_type" {
        let args = m.captures.args;
        if args == () || args.args == () { return []; }
        // `add_type({ name => … })` passes the pairs in one hashref.
        let pairs = args.args;
        let first = m.captures.first;
        if pairs.len() == 1 && first != () && !first.elements.is_empty() { pairs = first.elements; }
        let name = ();
        let name_span = ();
        let parent = ();
        for pair in classified_pairs(pairs, 0) {
            if pair.key == "name" && pair.value.Str != () {
                name = pair.value.Str;
                name_span = pair.value_span;
            }
            if pair.key == "parent" { parent = pair.value_span; }
        }
        return declared_constraint(pkg, name, name_span, parent);
    }
    if pattern == "declare" {
        let spec = m.captures.spec;
        if spec == () || spec.call_name != "as" || spec.call_args.is_empty() { return []; }
        let name = m.captures.name;
        return declared_constraint(pkg, name.str, name.span, spec.call_args[0].span);
    }
    []
}

// The constant sub a declaration installs: calling `X` yields its parent's
// constraint value.
fn declared_constraint(pkg, name, span, parent) {
    if name == () || span == () || parent == () || !is_callable_sub_name(name) { return []; }
    [#{
        Method: #{
            name: name,
            span: span,
            selection_span: span,
            params: [],
            is_method: false,
            return_type: (),
            doc: (),
            owner: #{ Class: pkg },
            display: (),
            hide_in_outline: false,
            opaque_return: false,
            outline_label: (),
            returns_value: parent,
            attr: (),
        }
    }]
}

// Which call names are constraint constructors. The 0-arity base constants
// are constraint VALUES too — `isa => Int` is a Type::Tiny object exactly
// like `InstanceOf['X']` — so they belong here, and core gates them on the
// enclosing package having IMPORTED the name (a `use Types::Standard
// qw/Str Int/`, or the full vocab from `-all`). Without that scoping a
// user's own `sub Str` anywhere would type as a constraint; with it, only
// packages that actually pulled the name in are affected.
fn type_constraint_names() {
    ["InstanceOf", "ConsumerOf", "Maybe",
     "Str", "Int", "Num", "LaxNum", "StrictNum",
     "ArrayRef", "HashRef", "CodeRef", "RegexpRef", "Undef",
     "Tuple", "Dict", "Map", "Optional", "Slurpy"]
}

// The rep a 0-arity base constant constrains to; () for names we cannot
// express.
fn base_constant_type(name) {
    if name == "Str" { return type_string(); }
    if name == "Int" || name == "Num" || name == "LaxNum" || name == "StrictNum" {
        return type_numeric();
    }
    if name == "ArrayRef" { return type_arrayref(); }
    if name == "HashRef" { return type_hashref(); }
    if name == "CodeRef" { return type_coderef(); }
    if name == "RegexpRef" { return type_regexp(); }
    if name == "Undef" { return type_undef(); }
    // Type::Tiny's Bool admits undef alongside 1, 0 and "".
    if name == "Bool" { return type_optional(type_bool()); }
    ()
}

// Names this vocabulary OWNS whose inner no `InferredType` describes:
// `Object` is "a blessed reference", `Any`/`Item` constrain nothing. They are
// constraints — typing them as user classes named `Object` is the bug this
// list exists to prevent — but they project no accessor type.
fn opaque_constraint_names() {
    ["Any", "Item", "Object", "Defined", "Ref", "Value",
     "ClassName", "RoleName", "GlobRef", "FileHandle", "ScalarRef",
     "Enum", "Dict", "Tuple", "Map", "Overload", "InstanceOf",
     "ConsumerOf", "HasMethods", "StrMatch", "Optional", "Maybe", "Slurpy"]
}

// What a param constrains, or () when it states nothing we can name.
fn param_inner(p) {
    if p.ty == () { return (); }
    constrained_inner(p.ty)
}

// A container constructor's params folded to the container it states, or
// () when the name is no container or its params are not its shape.
fn container_type(name, params) {
    if name == "ArrayRef" && params.len() == 1 { return type_list(param_inner(params[0])); }
    if name == "HashRef" && params.len() == 1 { return type_map(type_string(), param_inner(params[0])); }
    if name == "Map" && params.len() == 2 { return type_map(param_inner(params[0]), param_inner(params[1])); }
    if name == "Tuple" { return type_tuple(params.map(|p| param_inner(p))); }
    if name == "Dict" {
        // `key => Type` pairs; a slurpy entry types every other key.
        let entries = [];
        let i = 0;
        while i < params.len() {
            let p = params[i];
            if p.string != () && i + 1 < params.len() {
                entries.push([p.string, param_inner(params[i + 1])]);
                i += 2;
            } else {
                entries.push(param_inner(p));
                i += 1;
            }
        }
        return type_shape(entries);
    }
    // A slurpy container gives its values where its tuple or dict is read.
    if name == "Slurpy" && params.len() == 1 { return type_values(param_inner(params[0])); }
    ()
}

// Fold the constructor's params into the constrained INNER type, or () to
// decline. `params` is a list of #{ string, ty }. Arity is ours to handle.
// Fold a constructor to the constraint VALUE it produces, or () when the
// name is not ours. `type_constraint(())` says "a constraint of mine, inner
// not expressible" — distinct from declining, which lets Moose read the name
// as a class.
fn type_constraint_inner(name, params) {
    // `Optional[T]` is a slot of a `Dict` or `Tuple` that may be absent:
    // when present it holds a T.
    if name == "Optional" {
        if params.is_empty() { return type_constraint(()); }
        let inner = param_inner(params[0]);
        if inner == () { return type_constraint(()); }
        return type_constraint(type_hoped(inner));
    }
    let container = container_type(name, params);
    if container != () { return type_constraint(container); }
    if name == "Maybe" {
        // `Maybe[T]` permits undef OR a T — the honest `Optional<T>`, which
        // the lattice now models. The single param is a nested constructor
        // core typed `TypeConstraintOf(T)`; project T's inner and lift.
        // A bare `Maybe` with no parameter is still a constraint.
        if params.is_empty() { return type_constraint(()); }
        let inner = constrained_inner(params[0].ty);
        if inner == () { return type_constraint(()); }
        return type_constraint(type_optional(inner));
    }
    // 0-arity base constants take no params, so this precedes the arity gate.
    let base = base_constant_type(name);
    if base != () { return type_constraint(base); }

    // InstanceOf['Foo'] / ConsumerOf['Role'] — first string param is the class.
    if name == "InstanceOf" || name == "ConsumerOf" {
        if params.is_empty() { return type_constraint(()); }
        let cls = params[0].string;
        if cls == () { return type_constraint(()); }
        return type_constraint(type_class(cls));
    }

    // A name we own but cannot express an inner for. NOT a decline: reading
    // `Object` as a class named Object is exactly the miscarriage this
    // separation prevents.
    if opaque_constraint_names().contains(name) { return type_constraint(()); }

    // Not our vocabulary — the caller may legitimately read it as a class.
    ()
}

// ---- Import-scoped vocabulary ----

// Full export lists by module — authoritative from @EXPORT_OK at the
// installed version. These cover every name a user can legally import;
// `on_use` narrows to what the `use` line asks for (its tags
// expanded, everything for a bare `use`). New type constants added to a
// future Types::Standard release land here, nowhere else.

// Types::Standard's base type constants. Each ships is_X / assert_X / to_X
// companions; the export list and the check guards both project from here.
fn types_standard_bases() {
    [
        "Any", "Item",
        "Bool",
        "Undef", "Defined", "Value",
        "Str", "LaxNum", "StrictNum", "Num", "Int",
        "ClassName", "RoleName",
        "Ref", "CodeRef", "RegexpRef", "GlobRef", "FileHandle",
        "ArrayRef", "HashRef", "ScalarRef",
        "Object",
        "Map", "Optional", "Slurpy", "Tuple", "CycleTuple", "Dict",
        "Maybe", "Overload", "StrMatch", "OptList", "Tied",
        "Enum",
        "InstanceOf", "ConsumerOf", "HasMethods",
    ]
}

// Exported as plain functions, no companions.
fn types_standard_coercions() { ["MkOpt", "Join", "Split"] }

fn types_common_string_bases() {
    [
        "SimpleStr", "NonEmptySimpleStr",
        "NonEmptyStr",
        "LowerCaseStr", "UpperCaseStr",
        "LowerCaseSimpleStr", "UpperCaseSimpleStr",
        "StrLength", "DelimitedStr",
        "NumericCode", "Password", "StrongPassword",
    ]
}

fn types_common_numeric_bases() {
    [
        "PositiveNum", "PositiveOrZeroNum",
        "PositiveInt", "PositiveOrZeroInt",
        "NegativeNum", "NegativeOrZeroNum",
        "NegativeInt", "NegativeOrZeroInt",
        "SingleDigit",
        "NumRange", "IntRange",
    ]
}

// Type::Library generates each constraint as `sub X (;$)`: a parenless
// `ArrayRef[Str], default => …` stops at its one argument, and the options
// after it stay the caller's.
fn stubs() {
    [
        library("Types::Standard", types_standard_bases()),
        library("Types::Common::String", types_common_string_bases()),
        library("Types::Common::Numeric", types_common_numeric_bases()),
    ]
}

fn library(name, constraints) {
    let text = `package ${name};`;
    for c in constraints { text += ` sub ${c}(;$);`; }
    text
}

// Type::Library gives every constraint X it declares the companions
// `is_X($v)` (checks `$v` against X) and `assert_X($v)` (dies unless it
// passes). Both guard `$v` as X's inner type, read from whichever library the
// call names: one listed in `constraint_libraries` folds X through
// `type_constraint_inner` (and `is_Object` guards nothing), any other answers
// from the X that library's own source declares.
fn type_check_functions() {
    [
        #{ prefix: "is_", asserts: false },
        #{ prefix: "assert_", asserts: true },
    ]
}

// Libraries this vocabulary speaks for. Types::Standard declares most of its
// types through `$meta->$add_core_type` and parents held in lexicals, which no
// pattern reads; Types::Common re-exports Types::Standard's.
fn constraint_libraries() {
    ["Types::Standard", "Types::Common"]
}

// `$type->check($v)` / `$type->assert_valid($v)` on a constraint VALUE
// (`Int`, `InstanceOf['Foo']`, a `$type` holding one): core narrows `$v` to
// whatever the receiver constrains, so a `check` on any other object proves
// nothing.
fn type_check_methods() {
    [
        #{ name: "check", asserts: false },
        #{ name: "assert_valid", asserts: true },
    ]
}

// What a library exports: its constraints, each with its `is_X`, `assert_X`
// and `to_X`, and the plain functions beside them.
fn library_exports(name) {
    let standard = types_standard_bases();
    let string = types_common_string_bases();
    let numeric = types_common_numeric_bases();
    let coercions = types_standard_coercions();
    if name == "Types::Standard" { return #{ types: standard, coercions: coercions, other: ["slurpy"] }; }
    if name == "Types::Common::String" { return #{ types: string, coercions: [], other: [] }; }
    if name == "Types::Common::Numeric" { return #{ types: numeric, coercions: [], other: [] }; }
    if name == "Types::Common" { return #{ types: standard + string + numeric, coercions: coercions, other: ["slurpy"] }; }
    ()
}

fn prefixed(prefix, types) { types.map(|t| prefix + t) }

fn everything(lib) {
    lib.types + prefixed("is_", lib.types) + prefixed("assert_", lib.types) + prefixed("to_", lib.types)
        + lib.coercions + lib.other
}

// The names one word of the `use` line brings. Exporter::Tiny reads `-tag`
// and `:tag` alike; a `-word` that is no tag is an option (`-lexical`).
fn brought_by(word, lib) {
    if word.starts_with("+") {
        let t = word.sub_string(1);
        return [t, "is_" + t, "assert_" + t, "to_" + t];
    }
    let option = word.starts_with("-");
    if !option && !word.starts_with(":") { return [word]; }
    let tag = word.sub_string(1);
    if tag == "types" { return lib.types; }
    if tag == "is" || tag == "assert" || tag == "to" { return prefixed(tag + "_", lib.types); }
    if tag == "coercions" { return lib.coercions; }
    if option && tag != "all" && tag != "default" { return []; }
    everything(lib)
}

// What a `use` line of a library brings, as an Import: these libraries build
// their export lists at run time. A bare `use` reads as `-all`. Other
// re-exporters of Types::Standard ride this through `SyntheticUse
// "Types::Standard"` in a plugin of their own.
fn on_use(ctx) {
    let lib = library_exports(ctx.module_name);
    if lib == () { return []; }
    let asked = words(ctx.args);
    if asked.is_empty() { asked = ["-all"]; }
    let names = [];
    for word in asked { names += brought_by(word, lib); }
    if names.is_empty() { return []; }
    [#{
        Import: #{
            module_name: ctx.module_name,
            imported_symbols: names.map(|n| #{ local_name: n }),
            span: ctx.span,
        }
    }]
}
