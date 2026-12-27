// dbic: DBIx::Class result-class DSL → column + relationship accessors.
//
// A Result class declares its table shape with class-method calls:
//     __PACKAGE__->add_columns(qw/id name/);   # or  id => { data_type => ... }
//     __PACKAGE__->has_many(comments => 'Schema::Result::Comment', 'post_id');
//     __PACKAGE__->belongs_to(author => 'Schema::Result::User');
//
// A column installs an accessor + a `Bridged` HashKeyDef, so `$row->name` and
// the condition args `$rs->search({ name => ... })` resolve it — but NOT
// `$row->{name}`: a column isn't a hash slot (it's undef in DBIC). A
// relationship installs an accessor whose return names the related shape:
// has_many / many_to_many → a ResultSet, belongs_to / has_one / might_have → row.
//
// The declarator verbs live in the pattern's #any-of?; the flat arg
// names arrive via the `list` projection on the @args capture (the
// pattern-era `arg_names`). This plugin owns the verb vocabulary.
// `ClassUnder("DBIx::Class")` scopes synthesis to result classes at
// any depth. `load_components` parent registration stays core (generic mixin
// machinery). `overrides` state what the resultset's verbs return under
// each demand, so `$rs->search->find->col` and `my ($a) = $rs->all` compose;
// relationship typing is plain.

fn id() { "dbic" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() {
    [ #{ ClassUnder: "DBIx::Class" } ]
}

fn patterns() {
    [
        #{
            name: "class_decl",
            // Any receiver matches syntactically; the class-level-call
            // gate (`__PACKAGE__->…` / `CurrentClass->…`, never a
            // runtime `$rs->add_columns({...})`) is the
            // `is_package_receiver` projection checked in on_match —
            // "receiver is the current package" isn't expressible in
            // a pattern.
            query: `
(method_call_expression
  invocant: (_) @recv
  method: (_) @verb
  (#any-of? @verb "add_columns" "add_column" "has_many" "many_to_many"
                  "belongs_to" "has_one" "might_have")
  arguments: (_) @args
) @call
`,
            projections: #{
                recv: ["is_package_receiver"],
                args: ["list"],
            },
            expect: [
                #{ src: "__PACKAGE__->add_columns(qw/id name/);", matches: 1 },
                #{ src: "__PACKAGE__->has_many(comments => 'Schema::Result::Comment', 'post_id');", matches: 1 },
                // A runtime call still MATCHES (receiver gating is
                // on_match's job); the search verb never does.
                #{ src: "$rs->add_columns({ x => 1 });", matches: 1 },
                #{ src: "$rs->search({ x => 1 });", matches: 0 },
            ],
        },
        // A result class is a source of its schema, under its last name or
        // the one `source_name` gives it.
        #{
            name: "source",
            query: `
(method_call_expression
  invocant: (_) @recv
  method: (_) @verb
  (#any-of? @verb "table" "add_columns" "add_column" "source_name")
  arguments: (_) @args
) @call
`,
            projections: #{ recv: ["is_package_receiver"], args: ["list"] },
            expect: [
                #{ src: "__PACKAGE__->table('artist');", matches: 1 },
                #{ src: "__PACKAGE__->source_name('Painter');", matches: 1 },
                #{ src: "__PACKAGE__->has_many(cds => 'CD');", matches: 0 },
            ],
        },
        // `load_namespaces` pairs `NS::ResultSet::Artist` with
        // `NS::Result::Artist`.
        #{
            name: "resultset_class",
            query: `(package_statement name: (_) @name (#match? @name "::ResultSet::"))`,
            triggers: [ #{ ClassIsa: "DBIx::Class::ResultSet" } ],
            expect: [
                #{ src: "package My::Schema::ResultSet::Artist;", matches: 1 },
                #{ src: "package My::Schema::Result::Artist;", matches: 0 },
            ],
        },
        #{
            name: "schema",
            query: `
(method_call_expression
  invocant: (_) @recv
  method: (_) @verb
  (#any-of? @verb "load_namespaces" "load_classes")
) @call
`,
            triggers: [ #{ ClassIsa: "DBIx::Class::Schema" } ],
            projections: #{ recv: ["is_package_receiver"] },
            expect: [ #{ src: "__PACKAGE__->load_namespaces;", matches: 1 } ],
        },
    ]
}

// A resultset is there for its rows: one is shown as `ResultSet<Artist>`, and
// the columns its verbs name are an artist's.
fn containers() {
    [ #{ class: "DBIx::Class::ResultSet", holds: "row" } ]
}

// Resultset/row verbs whose FIRST hashref arg is keyed by COLUMN names — the
// `\%cond` of `search(\%cond, \%attrs)`, the `\%cols` of `create`/`update`.
// Core links those keys to the class's columns (so renaming a column rewrites
// them) and, crucially, ONLY at the place named: the trailing `\%attrs`
// hash (`order_by`/`rows`/`group_by`/…) is NOT column-keyed and stays out.
// Owning the verb list here (not in core) keeps core from hardcoding DBIC's API.
fn column_keyed_verbs() {
    let verbs = ["search", "search_rs", "find", "find_or_create", "find_or_new",
                 "update", "update_or_create", "create", "new", "new_result", "populate",
                 "count", "single"];
    let out = [];
    // A result class answers its resultset's verbs too (`User->search(...)`).
    // It is a `Row`, through `Core` or by loading the component; `Core` is
    // named as well for a project whose DBIC is not installed, where nothing
    // says that `Core` is one.
    for class in ["DBIx::Class::ResultSet", "DBIx::Class::Row", "DBIx::Class::Core"] {
        for verb in verbs {
            out += #{ target: #{ Method: #{ class: class, name: verb } }, place: #{ from_start: 0 } };
        }
    }
    out
}

// Methods every DBIC class answers by inheriting `DBIx::Class::Core` and
// friends. Component loading grants them at runtime, so no static walk sees
// a declaration — the unresolved-method diagnostic must stay silent on them.
// Core keeps only the true UNIVERSAL:: surface; this list is DBIC's, so it
// lives here.
fn meta_methods() {
    ["add_columns", "add_column", "set_primary_key", "table",
     "resultset_class", "has_many", "has_one", "belongs_to",
     "might_have", "many_to_many", "load_components", "load_own_components"]
}

// The names `resultset` picks from. A schema looks among its own classes
// first, a resultset class of a name ahead of the plain one, then among every
// schema's: result classes live in another file than their schema, and only
// their names say which one it is.
fn rails() {
    [
        #{ name: "dbic-resultsets", reached_from: ["DBIx::Class::Sources"] },
        #{ name: "dbic-sources", reached_from: ["DBIx::Class::Sources"] },
    ]
}

// What DBIC's methods return. A resultset holds one of its rows, `row`, and
// that is what its verbs give back; `_of` is ours, and makes one. A `Method`
// here is reached through the receiver's class and its MRO: a custom
// resultset inherits them, and one that redefines `search` answers for
// itself. Declared, these answers are what a reader gets without the
// resultset's own body being solved.
fn overrides() {
    let schema = "DBIx::Class::Schema";
    let rs = "DBIx::Class::ResultSet";
    let column = "DBIx::Class::ResultSetColumn->new";
    let row = "$_[0]->{row}";
    let rows = "map { $_[0]->{row} } $_[0]->_ids";
    let same = "$_[0]";
    let out = [
        returns(schema, "resultset", "my ($self, $name) = @_; return $self->_sources->$name",
                "resultset is the resultset of the source it names"),
        returns(schema, "_sources", "'DBIx::Class::Sources'",
                "a schema nothing names picks from every schema's sources"),
        returns(rs, "_of", "my ($class, $row) = @_; return bless { row => $row }, $class",
                "a resultset of those rows"),
        returns(rs, "all", "return wantarray ? " + rows + " : 0",
                "all yields its rows in list context, their count in scalar"),
        returns(rs, "populate", "return wantarray ? " + rows + " : [" + rows + "]",
                "populate yields the created rows in list context, an arrayref of them in scalar"),
        returns(rs, "get_column", column, "get_column is a column of the resultset"),
        returns(rs, "count_rs", column, "count_rs is the count column of a counting resultset"),
        returns(rs, "pager", "DBIx::Class::ResultSet::Pager->new", "pager is the paged resultset's pager"),
        returns(rs, "search_related", "my ($self, $rel) = @_; return $self->{row}->$rel",
                "search_related is the resultset of the relationship it names"),
        returns("DBIx::Class::Row", "related_resultset", "my ($self, $rel) = @_; return $self->$rel",
                "related_resultset is the resultset of the relationship it names"),
    ];
    for class in [rs, "DBIx::Class::Row"] {
        out += returns(class, "result_source", "DBIx::Class::ResultSource::Table->new",
                       "result_source is the source the rows come from");
    }
    for verb in ["connect", "connection", "clone"] {
        out += returns(schema, verb, "bless {}, ref($_[0]) || $_[0]", verb + " is a schema of the class it is called on");
    }
    for verb in ["search", "search_literal", "search_like"] {
        out += returns(rs, verb, "return wantarray ? " + rows + " : $_[0]",
                       verb + " yields its rows in list context, a resultset of the same rows in scalar");
    }
    for verb in ["search_rs", "page", "slice", "as_subselect_rs", "reset"] {
        out += returns(rs, verb, same, verb + " is a resultset of the same rows");
    }
    for verb in ["find", "first", "single", "next", "create", "new_result", "find_or_new",
                 "find_or_create", "update_or_create", "update_or_new"] {
        out += returns(rs, verb, row, verb + " is one row of the resultset");
    }
    for verb in ["count", "update_all", "delete_all"] {
        out += returns(rs, verb, "0", verb + " is a number");
    }
    for verb in ["insert", "update", "delete", "set_columns", "insert_or_update", "update_or_insert", "copy"] {
        out += returns("DBIx::Class::Row", verb, same, verb + " is a row of the same class");
    }
    out
}

fn returns(class, name, code, reason) {
    #{ target: #{ Method: #{ class: class, name: name } }, returns: code, reason: reason }
}

fn is_relationship(verb) {
    verb == "has_many" || verb == "many_to_many" || verb == "belongs_to" || verb == "has_one" || verb == "might_have"
}

// A column accessor: a get/set Method plus a `Bridged` HashKeyDef (resolves the
// search-condition / constructor arg keys — never a `$row->{col}` deref).
fn column_actions(name, span, pkg) {
    let out = [];
    out += #{
        Method: #{
            name: name,
            span: span,
            selection_span: span,
            params: [ #{ name: "$val", "default": (), is_slurpy: false, is_invocant: false } ],
            is_method: true,
            return_type: (),
            doc: (),
            owner: (),
            display: (),
            hide_in_outline: false,
            opaque_return: false,
        }
    };
    if pkg != () {
        out += #{
            HashKeyDef: #{
                name: name,
                // A column lives in its own owner namespace, NOT as a `$row->{col}`
                // hash slot (undef in DBIC) — `owner_bridged`, not `Class`.
                owner: owner_bridged(pkg),
                span: span,
                selection_span: span,
            }
        };
    }
    out
}

// A relationship accessor: a no-arg Method whose return names the
// related shape. `ret` is the InferredType (ResultSet class or row class).
fn relationship_method(name, span, ret) {
    #{
        Method: #{
            name: name,
            span: span,
            selection_span: span,
            params: [],
            is_method: true,
            return_type: ret,
            doc: (),
            owner: (),
            display: (),
            hide_in_outline: false,
            opaque_return: false,
        }
    }
}

// Where the sources of the schema `ns` are looked up, in this order: its
// resultset classes, its result classes, both again for the namespaces nested
// in its own (`load_namespaces(result_namespace => 'Auth::Result')` has them),
// then the rails.
fn sources_of(ns) {
    ["", "::Plain", "::Nested", "::Nested::Plain"].map(|place| "DBIx::Class::Sources::" + ns + place)
}

fn last_name(class) {
    let parts = class.split("::");
    parts[parts.len() - 1]
}

// The schema a class is of, by where its name puts it: `NS::Result::X` and
// `NS::ResultSet::X` as `load_namespaces` has it, `NS::X` as `load_classes`.
fn schema_of(class) {
    for part in ["::Result::", "::ResultSet::"] {
        let at = class.index_of(part);
        if at >= 0 { return class.sub_string(0, at); }
    }
    around(class)
}

// `Big::Main` of `Big::Main::Auth`; nothing of `Big`.
fn around(ns) {
    let at = ns.len() - last_name(ns).len() - 2;
    if at > 0 { ns.sub_string(0, at) } else { () }
}

// The name a schema files the result or resultset class `class` under: what
// follows its namespace, `Foo::Bar` for `NS::Result::Foo::Bar`.
fn source_name(class) {
    let ns = schema_of(class);
    if ns == () { return class; }
    for part in ["::Result::", "::ResultSet::"] {
        if class.index_of(part) == ns.len() { return class.sub_string(ns.len() + part.len()); }
    }
    class.sub_string(ns.len() + 2)
}

fn package_named(name, at) {
    #{ Symbol: #{ name: name, kind: "Package", span: at, selection_span: at, detail: "None", hide_in_outline: true } }
}

fn method_on(owner, name, at, code) {
    #{
        Method: #{
            name: name,
            owner: owner,
            span: at,
            selection_span: at,
            params: [],
            is_method: true,
            return_type: code,
            hide_in_outline: true,
        }
    }
}

// The method a call by the name `name` runs when the name is qualified
// (`$sources->$name` with `Foo::Bar`): perl runs the sub of that name.
fn sub_named(name, at, code) {
    let place = name.sub_string(0, name.len() - last_name(name).len() - 2);
    method_on(#{ Class: place }, last_name(name), at, code)
}

// `code` is the resultset named `name`, on a rail and for its own schema.
fn source(name, at, class, code, rail) {
    if name.contains("::") { return [ sub_named(name, at, code) ]; }
    let out = [ method_on(#{ Rail: rail }, name, at, code) ];
    let ns = schema_of(class);
    let place = if rail == "dbic-resultsets" { 0 } else { 1 };
    while ns != () {
        out += method_on(#{ Class: sources_of(ns)[place] }, name, at, code);
        // Any namespace around it may be the schema's.
        ns = around(ns);
        if place < 2 { place += 2; }
    }
    out
}

fn on_match(pattern, m) {
    let out = [];
    let class = m["package"];
    let at = if m.package_span != () { m.package_span } else { m.span };

    if pattern == "resultset_class" {
        let row = class;
        row.replace("::ResultSet::", "::Result::");
        return source(source_name(class), at, class, class + "->_of(bless {}, '" + row + "')", "dbic-resultsets");
    }
    if pattern == "schema" {
        if m.captures.recv.is_package_receiver != true { return out; }
        let places = sources_of(class);
        let out = [ method_on(#{ Class: class }, "_sources", at, "'" + places[0] + "'") ];
        for i in 0..places.len() {
            let next = if i + 1 < places.len() { places[i + 1] } else { "DBIx::Class::Sources" };
            out += package_named(places[i], at);
            out += #{ PackageParent: #{ "package": places[i], parent: next } };
        }
        return out;
    }
    if pattern == "source" {
        if m.captures.recv.is_package_receiver != true { return out; }
        let code = "DBIx::Class::ResultSet->_of(bless {}, '" + class + "')";
        if m.captures.verb.text != "source_name" {
            let out = source(source_name(class), at, class, code, "dbic-sources");
            // `resultset` takes the result class's own name too.
            if class.contains("::") { out += sub_named(class, at, code); }
            return out;
        }
        let named = m.captures.args.list;
        if named == () || named.len() < 1 { return out; }
        return source(named[0][0], at, class, code, "dbic-sources");
    }

    let verb = m.captures.verb.text;

    // Class-level declaration only: `__PACKAGE__->add_columns(...)`, never a
    // runtime `$rs->add_columns({...})` (a query op, not a column decl).
    let recv = m.captures.recv;
    if recv == () || recv.is_package_receiver != true { return out; }

    let args = m.captures.args;
    if args == () { return out; }
    let names = args.list;
    if names == () || names.len() < 1 { return out; }

    if verb == "add_columns" || verb == "add_column" {
        // Every flattened name is a column (the hashref option values
        // carry no name and never reach the `list` projection).
        for pair in names {
            out += column_actions(pair[0], pair[1], m["package"]);
        }
        return out;
    }

    if is_relationship(verb) {
        // names[0] is the accessor, names[1] (if present) the related class.
        let acc = names[0];
        let ret = ();
        if verb == "many_to_many" {
            // `many_to_many(roles => 'user_roles', 'role')`: the rows the
            // relationship `role` of the `user_roles` rows names.
            if names.len() >= 3 {
                ret = "DBIx::Class::ResultSet->_of($_[0]->" + names[1][0] + "->first->" + names[2][0] + ")";
            }
        } else if verb == "has_many" {
            // The related rows' resultset.
            ret = if names.len() >= 2 {
                "DBIx::Class::ResultSet->_of(bless {}, '" + names[1][0] + "')"
            } else {
                "DBIx::Class::ResultSet->new"
            };
        } else if names.len() >= 2 {
            ret = "bless {}, '" + names[1][0] + "'";
        }
        out += relationship_method(acc[0], acc[1], ret);
        return out;
    }

    out
}
