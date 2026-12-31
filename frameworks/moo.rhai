// moo: the Moo/Moose `has` accessor-option vocabulary. A `has` declaration's
// non-default options each synthesize a method whose NAME follows a per-option
// convention:
//
//   predicate => 1   -> has_<attr>     (private attr `_x` -> `_has_x`)
//   clearer   => 1   -> clear_<attr>   (private attr `_x` -> `_clear_x`)
//   writer    => 'set_x'   -- explicit name, takes one value arg
//   reader    => 'get_x'   -- explicit name
//   handles => { local => 'remote', ... } / [qw/m.../]
//                    -> one method per local name; when the attribute's isa is
//                       a class, the delegated method's return edges to the
//                       remote method on that class
//
// `builder` names a method the class writes, so it makes none: core reads it
// by `has_fills`.
//
// Core peels the `has` arg list flat (rule #1 — only the builder touches
// tree-sitter) and per-arg classifies its `value_shape`; this plugin pairs
// the option tail with the shared `classified_pairs` host fn (the same
// primitive `to` uses) and reads each value's shape. No keyword allowlist in
// core, so a new keyword needs no core edit. What lives HERE is the
// vocabulary: which keyword maps to which name pattern and return behavior;
// arms below ignore keywords/shapes
// they don't act on. The default accessor / isa / constructor-key synthesis is
// still native in `visit_has_call`; this plugin is the seam beyond it.

fn id() { "moo" }

fn api() { 2 }
fn language() { "perl" }

// The base role engines this family ships: `use`-ing one makes the
// consuming package a ROLE (is_role_package; the composer-mismatch
// diagnostic skips roles — their requires obligations transfer to the
// eventual class composer). Core holds NO list of its own — this
// manifest and any third-party plugin's are the whole set. House kits
// that re-export one of these can instead emit SyntheticUse (see
// adr/role-contracts.md). Role::Tiny::With is deliberately absent: it
// grants `with` to plain classes.
fn role_makers() {
    ["Moo::Role", "Moose::Role", "Mouse::Role", "Role::Tiny"]
}

// Methods the family grants every class it touches: `meta` is the metaclass
// accessor, and `does` is Moose's lowercase companion to UNIVERSAL's `DOES`.
// Both resolve through metaclass machinery no static walk sees, so the
// unresolved-method diagnostic consults this rather than a name list in core.
fn meta_methods() { ["meta", "does"] }

// The `has`/`option` declaration shape, query-declared. The attr-name
// head arrives via the `list` projection on @attrs (covers `has 'x'`,
// `has [qw/a b/]`, `has \@attrs` through the constant fold); the option
// tail arrives as full ArgInfos via the `args` transition projection so
// the shared `classified_pairs` host fn keeps pairing it; `isa` is the
// one Moo-semantic resolution core performs (string vocabulary +
// constraint-constructor fold). A bare `has 'x';` (no option tail, no
// list_expression) doesn't match — nothing to synthesize beyond the
// native accessor.
fn patterns() {
    [
        #{
            name: "has_decl",
            query: `
([
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
]
(#any-of? @verb "has" "option"))
`,
            bind_args: #{ of: "args", names: #{ attrs: #{ from_start: 0 } } },
            projections: #{
                attrs: ["list"],
                args: ["args"],
            },
            expect: [
                #{ src: "has token => (is => 'ro', predicate => 1);", matches: 1,
                   captures: #{ verb: "has", attrs: "token" } },
                #{ src: "has '_secret', is => 'ro', clearer => 1;", matches: 1 },
                #{ src: "option verbose => (is => 'ro', format => 'i');", matches: 1 },
                // A `has` with no options matches; it has no option to read.
                #{ src: "has 'plain';", matches: 1 },
                #{ src: "$obj->has('x', 1);", matches: 0 },
            ],
        },
        // `around NAMES => CALLABLE` and its siblings: names first, one or
        // more or a list of them, and the callable last.
        #{
            name: "method_modifier",
            triggers: modifier_triggers(),
            query: `
([
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
]
(#any-of? @verb "around" "before" "after"))
`,
            projections: #{ args: ["args"] },
            expect: [
                #{ src: "around save => sub { my ($orig, $self) = @_; $self->$orig };", matches: 1,
                   captures: #{ verb: "around" } },
                #{ src: "before(['load', 'save'] => sub { 1 });", matches: 1 },
                #{ src: "after 'load', 'save', \\&log_it;", matches: 1 },
                #{ src: "around;", matches: 0 },
                #{ src: "$obj->around('x', sub { 1 });", matches: 0 },
            ],
        },
    ]
}

// The modules whose `use` grants the consuming package Moo-family `has`
// semantics: native accessor/constructor-key synthesis, the flavor's isa
// vocabulary, and the keyword surface each module exports into the
// consumer. Core holds NO module list — this manifest (plus any
// third-party plugin's) is the whole set; the builder bakes
// module → (flavor, keywords) at plugin load. `flavor` selects which of
// core's rule sets applies ("Moo" / "Moose"); Mojo::Base is absent by
// design — its `-base` gate is structural, not a name match. `base` is the
// class a consuming class inherits until it `extends` another, so `->new`
// resolves to the real constructor; role makers name none.
fn moo_keywords() { ["has", "with", "extends", "around", "before", "after"] }
fn moose_keywords() {
    moo_keywords() + ["override", "super", "inner", "augment", "confess", "blessed"]
}

// What `new` is called with reaches `BUILDARGS` as its named arguments and
// `BUILD` as the hashref after the object, so a key either reads is a key a
// constructor call passes.
fn constructor_inputs() {
    [
        #{ from: "BUILDARGS", slot: "Named", to: "new" },
        #{ from: "BUILD", slot: #{ At: 1 }, to: "new" },
    ]
}

// What `new` leaves in an attribute's slot when a call does not give it, and
// the options under which the slot may not hold what the call gave.
fn has_fills() {
    #{ "default": "default", builder: "builder", builder_prefix: "_build_", built: "lazy", built_by: ["lazy_build"],
       unkept: ["coerce"], set_by: ["writer", "accessor", "clearer", "lazy_build"] }
}

fn framework_mode_makers() {
    [
        #{ "module": "Moo", flavor: "Moo", imports: moo_keywords(), base: "Moo::Object", inputs: constructor_inputs(), ctor_key_option: "init_arg", fills: has_fills() },
        // `requires` is role-only sugar; a plain class never calls it.
        #{ "module": "Moo::Role", flavor: "Moo", imports: moo_keywords() + ["requires"], ctor_key_option: "init_arg", fills: has_fills() },
        // Dancer2::Plugin re-exports Moo's `has`/`with`/... into the consuming
        // plugin package, so `has my_setting => (...)` there wants the same
        // accessor synthesis.
        #{ "module": "Dancer2::Plugin", flavor: "Moo", imports: moo_keywords(), ctor_key_option: "init_arg", fills: has_fills() },
        // Role::Tiny / Role::Tiny::With behave like Moo::Role for our
        // purposes: they export `with` (and `requires`, via the role sugar)
        // into the consuming package.
        #{ "module": "Role::Tiny", flavor: "Moo", imports: moo_keywords() + ["requires"] },
        #{ "module": "Role::Tiny::With", flavor: "Moo", imports: moo_keywords() + ["requires"] },
        // MooX::Options' `option` is a `has` with extra option-parsing keys;
        // it routes through the shared `has` path at the call site, gated on
        // the `option` keyword being in this import surface.
        #{ "module": "MooX::Options", flavor: "Moo", imports: moo_keywords() + ["option"], ctor_key_option: "init_arg", fills: has_fills() },
        #{ "module": "Moose", flavor: "Moose", imports: moose_keywords(), base: "Moose::Object", inputs: constructor_inputs(), ctor_key_option: "init_arg", fills: has_fills() },
        #{ "module": "Moose::Role", flavor: "Moose", imports: moose_keywords() + ["requires"], ctor_key_option: "init_arg", fills: has_fills() },
        // Mouse mimics Moose's keyword and `has` surface.
        #{ "module": "Mouse", flavor: "Moose", imports: moose_keywords(), base: "Mouse::Object", inputs: constructor_inputs(), ctor_key_option: "init_arg", fills: has_fills() },
        #{ "module": "Mouse::Role", flavor: "Moose", imports: moose_keywords() + ["requires"], ctor_key_option: "init_arg", fills: has_fills() },
    ]
}

// `extends 'Base'` assigns the package's parents, and `with 'Role', 'Other'`
// composes roles into it, which a later `extends` leaves alone. A row holds for
// every module above of its flavor.
fn class_names() {
    let out = [];
    for flavor in ["Moo", "Moose"] {
        for row in [["extends", "replaces"], ["with", "composes"]] {
            out += #{ at: #{ "call": #{ target: #{ Sub: #{ "package": flavor, name: row[0] } }, place: #{ any: true } } },
                      inherits: row[1] };
        }
    }
    out
}

// The options `has` takes after the attribute's name. Moo installs `has`
// from `import`, so no source declares it: the keys sit on the module's
// package line and a `has` call binds to the module that granted it.
fn input_keys() {
    let out = [];
    for m in ["Moo", "Moo::Role"] {
        out += #{ slot: #{ target: #{ Sub: #{ "package": m, name: "has" } }, place: #{ names_after: 1 } },
                  keys: option_keys(moo_has_options()) };
    }
    for m in ["Moose", "Moose::Role", "Mouse", "Mouse::Role"] {
        out += #{ slot: #{ target: #{ Sub: #{ "package": m, name: "has" } }, place: #{ names_after: 1 } },
                  keys: option_keys(moose_has_options()) };
    }
    out
}

fn option_keys(options) {
    let keys = [];
    for opt in options {
        keys += #{ name: opt[0], doc: opt[1] };
    }
    keys
}

fn moo_has_options() {
    [
        ["is", "`ro`, `rw`, `rwp` (private writer `_set_NAME`) or `lazy` (`ro` + `lazy` + `builder`)."],
        ["isa", "A check run on every value: a coderef that dies on a bad one, or a type constraint."],
        ["coerce", "A coderef that turns the value given into the value stored, run before `isa`."],
        ["handles", "Methods to delegate to the value: a list, a hashref of local => remote, or a role."],
        ["trigger", "A coderef called with the object and the new value whenever the value is set; `1` calls `_trigger_NAME`."],
        ["default", "The value when none is given: a non-reference, or a coderef called with the object."],
        ["builder", "The method that builds the value when none is given; `1` names `_build_NAME`."],
        ["predicate", "The name of a method that says whether the value is set; `1` names `has_NAME`."],
        ["clearer", "The name of a method that unsets the value; `1` names `clear_NAME`."],
        ["lazy", "Build the default on first read instead of at construction."],
        ["required", "`new` dies when the value is not given."],
        ["reader", "The name of the read accessor, in place of the attribute's name."],
        ["writer", "The name of a separate write accessor."],
        ["weak_ref", "Weaken the stored reference."],
        ["init_arg", "The key `new` takes the value by; `undef` takes none."],
        ["moosify", "A coderef, or list of them, run on the attribute spec when Moose inflates the class."],
    ]
}

fn moose_has_options() {
    [
        ["is", "`ro`, `rw` or `bare` (no accessor)."],
        ["isa", "The type constraint every value must meet, or a class name."],
        ["does", "A role every value must do."],
        ["coerce", "Run the type constraint's coercion on a value given."],
        ["handles", "Methods to delegate to the value: a list, a hashref, a regex or a role."],
        ["trigger", "A coderef called with the object, the new value and the old whenever the value is set."],
        ["default", "The value when none is given: a non-reference, or a coderef called with the object."],
        ["builder", "The method that builds the value when none is given."],
        ["lazy", "Build the default on first read instead of at construction."],
        ["lazy_build", "`lazy`, `required`, `builder => _build_NAME`, with `clear_NAME` and `has_NAME`."],
        ["required", "`new` dies when the value is not given."],
        ["predicate", "The name of a method that says whether the value is set."],
        ["clearer", "The name of a method that unsets the value."],
        ["reader", "The name of the read accessor."],
        ["writer", "The name of the write accessor."],
        ["accessor", "The name of the read/write accessor."],
        ["init_arg", "The key `new` takes the value by; `undef` takes none."],
        ["weak_ref", "Weaken the stored reference."],
        ["auto_deref", "Return an array or hash value as a list in list context."],
        ["traits", "Attribute traits to apply."],
        ["documentation", "A string the attribute carries for introspection."],
        ["initializer", "A method or coderef called with the value at construction to set it."],
    ]
}

// `new` returns an object of the class it was called on. Moo::Object's own
// body says so only on paths it can type: its `->BUILDALL` arm calls a
// method Moo generates at runtime, so without this every Moo-built value is
// open (`Shop::Item|…`), and an open value never warns that it may be undef.
// Moose::Object's hands the work to `new_object`, one of whose two ways out
// is a metaclass and the other untyped. Mouse's body types on its own.
fn overrides() {
    [
        #{
            target: #{ Method: #{ class: "Moo::Object", name: "new" } },
            returns: "$_[0]",
            reason: "Moo's constructor returns the object it builds; its BUILDALL path calls a method generated at runtime",
        },
        #{
            target: #{ Method: #{ class: "Moose::Object", name: "new" } },
            returns: "$_[0]",
            reason: "Moose's constructor returns the object its class's metaclass builds",
        },
    ]
}

// The blocks a type declaration is written with (`where { @$_ }`), for the
// modules whose source names no export list that holds them: Mouse's is an
// argument to `Mouse::Exporter`, and MooseX::Types' `import` calls
// Moose::Util::TypeConstraints'.
fn stubs() {
    [`
        package Mouse::Util::TypeConstraints;
        sub where(&);
        sub message(&);
        sub via(&);
        sub optimize_as(&);

        package MooseX::Types;
        sub where(&);
        sub message(&);
        sub via(&);
        sub inline_as(&);
    `]
}

// Derived from the maker manifest, so the plugin's accessor-option
// vocabulary can never fire for a module core doesn't grant `has`
// semantics (or vice versa) — one declaration feeds both gates.
fn triggers() {
    let out = [];
    for m in framework_mode_makers() {
        out.push(#{ UsesModule: m["module"] });
    }
    out
}

// Every module a plugin says gives a package Moo's or Moose's words, and the
// one that is nothing but the modifiers.
fn modifier_triggers() {
    [ #{ Flavor: "Moo" }, #{ Flavor: "Moose" }, #{ UsesModule: "Class::Method::Modifiers" } ]
}

// Keywords whose value names a method to synthesize. `builder` names one the
// class writes (`has_fills`): declaring it here would hide that one. Any OTHER option keyword
// (`is`/`isa`/`default`/`lazy`/`coerce`/`required`/`trigger`/…) carries data,
// not a method name — its value (`'ro'`, `'Str'`, …) must NOT mint a symbol.
// This gate is the whole fix for the phantom-`ro`/`rw`/`lazy` regression: core
// hands every fat-comma option through by value shape (rule #1), and the
// vocabulary of "which keyword produces a name" lives here (rule #8/#10).
fn names_a_method(kw) {
    kw == "reader" || kw == "writer" || kw == "accessor"
        || kw == "predicate" || kw == "clearer" || kw == "handles"
}

// Derive a `=> 1` shorthand name: `prefix + attr`, with the Moo/Moose private
// convention that a leading `_` on the attribute moves to the front of the
// derived name (`_token` + predicate -> `_has_token`, not `has__token`).
fn derive_name(prefix, attr) {
    if attr.starts_with("_") {
        "_" + prefix + attr.sub_string(1)
    } else {
        prefix + attr
    }
}

// A plain method symbol with no return type — predicate (returns bool),
// clearer (returns undef).
// `attr` enrolls the method in the attribute's projection group: rename
// of the attr re-derives this method's name (when it embeds the attr) and
// references from any group spelling include its call sites. Pass () for
// methods whose identity is NOT the attr's (handles delegations).
fn plain_method(name, span, params, attr) {
    #{
        Method: #{
            name: name,
            span: span,
            selection_span: span,
            params: params,
            is_method: true,
            return_type: (),
            doc: (),
            owner: (),
            display: (),
            hide_in_outline: false,
            opaque_return: false,
            outline_label: (),
            attr: attr,
        }
    }
}

// The object `handles` calls on, as Perl: what the attribute's reader
// returns. () where nothing reads it by a name, or where `traits` lets a
// plain value answer method names of its own (`elements`, `push`).
fn delegate(pairs, attr) {
    let reader = ();
    for opt in pairs {
        let word = opt.value.Str;
        if opt.key == "traits" { return (); }
        if opt.key == "is" && reader == () && word != () && word != "bare" { reader = attr; }
        if opt.key == "reader" && word != () { reader = word; }
    }
    if reader == () { return (); }
    "$_[0]->" + reader
}

// The `=> 1` shorthand: the generic value-shape is `Num("1")`.
fn is_shorthand(val) {
    val.Num == "1"
}

// `handles => {l => r}` / `[qw/m/]` as `[local, remote]` pairs. The
// "arrayref entry is its own remote" rule is Moo's, so it lives here:
// the generic primitive just hands us `HashPairs` / `ArrayItems`.
fn handles_pairs(val) {
    if val.HashPairs != () { return val.HashPairs; }
    let out = [];
    if val.ArrayItems != () {
        for n in val.ArrayItems { out.push([n, n]); }
    }
    out
}

// What a call of each modifier wraps. `around` runs in the method's place;
// the other two run beside it, and what they return is dropped.
fn modifier_emissions(m) {
    let out = [];
    let args = m.captures.args.args;
    if args == () || args.len() < 2 { return out; }
    let callable = args[args.len() - 1];
    for i in 0..(args.len() - 1) {
        let arg = args[i];
        let names = arg.value_shape.ArrayItems;
        if names == () { names = arg.string_values; }
        for name in names {
            if !is_callable_sub_name(name) { continue; }
            out += #{
                WrapMethod: #{
                    name: name,
                    span: if arg.content_span != () { arg.content_span } else { arg.span },
                    callable: callable.span,
                    around: m.captures.verb.text == "around",
                }
            };
        }
    }
    out
}

fn on_match(pattern, m) {
    if pattern == "method_modifier" { return modifier_emissions(m); }
    let out = [];
    let attrs_cap = m.captures.attrs;
    let args_cap = m.captures.args;
    if attrs_cap == () || args_cap == () { return out; }

    let attr_names = attrs_cap.list;
    if attr_names == () || attr_names.len() < 1 { return out; }

    // The accessor options are the keyval tail after the attr-name head
    // (always one arg — a name or `[qw/…/]`), paired by the shared host fn
    // over the flattened arg list. Each `opt.value` is a `value_shape`.
    let pairs = classified_pairs(args_cap.args, 1);

    for attr_pair in attr_names {
        let attr = attr_pair[0];
        // `+attr` modifies a parent-declared attribute — its options
        // apply to the parent's attr; don't mint methods under `+x`.
        if attr.starts_with("+") { continue; }
        let span = attr_pair[1];

        for opt in pairs {
            let kw = opt.key;
            let val = opt.value;

            // `lazy_build => 1` (Moose) makes a clearer and a predicate, and
            // calls a builder the class writes (`has_fills`).
            if kw == "lazy_build" && is_shorthand(val) {
                out += plain_method(derive_name("clear_", attr), span, [], attr);
                out += plain_method(derive_name("has_", attr), span, [], attr);
                continue;
            }

            // Only name-producing keywords mint a method. Everything else
            // (is/isa/default/lazy/…) carries data, not a method name.
            if !names_a_method(kw) { continue; }

            if kw == "handles" {
                let object = delegate(pairs, attr);
                // One method per delegated name, calling the remote one.
                for pair in handles_pairs(val) {
                    let local = pair[0];
                    let remote = pair[1];
                    out += #{
                        Method: #{
                            name: local,
                            span: span,
                            selection_span: span,
                            params: [],
                            is_method: true,
                            return_type: if object == () { () } else { object + "->" + remote },
                            doc: (),
                            owner: (),
                            display: (),
                            hide_in_outline: false,
                            opaque_return: false,
                            outline_label: (),
                            attr: (),
                        }
                    };
                }
                continue;
            }

            // Resolve the method name: shorthand derives from the attr, an
            // explicit string is used verbatim. Anchor point matters for rename:
            // an explicit string IS where the method name is written, so the
            // method's decl span is that string — renaming the attr (when the
            // name embeds it) then rewrites the defining string too, not just
            // the call sites (else Moo keeps minting `has_size` while callers
            // say `has_dim`). The `=> 1` derived name has no string; Moo
            // regenerates it from the attr at runtime, so the attr span is right.
            let name = ();
            let name_span = span;
            if is_shorthand(val) {
                if kw == "predicate" { name = derive_name("has_", attr); }
                else if kw == "clearer" { name = derive_name("clear_", attr); }
                // writer/reader have no `=> 1` shorthand in Moo.
            } else if val.Str != () {
                name = val.Str;
                name_span = if opt.value_content_span != () { opt.value_content_span }
                            else { opt.value_span };
            }
            if name == () { continue; }

            // writer/accessor take a value arg; the rest take none.
            let params = [];
            if kw == "writer" || kw == "accessor" {
                params = [ #{ name: "$val", "default": (), is_slurpy: false, is_invocant: false } ];
            }
            out += plain_method(name, name_span, params, attr);
        }
    }

    out
}
