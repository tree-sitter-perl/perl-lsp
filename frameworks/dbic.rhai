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
    ]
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

// What the resultset's verbs return, by the demand the caller puts on them.
// Keyed by the class, so a call reaches them through its receiver's class and
// its MRO (a custom resultset inherits them; one that redefines `search`
// answers for itself). In list demand `search` / `all` / `populate` yield the
// rows; in scalar demand `search` is a same-row resultset, `all` the row count
// and `populate` an arrayref of the rows it created. The one-row verbs answer
// a row of the receiver's class and `page` / `slice` a resultset like it.
// A row's own writes (`insert`, `update`, `delete`, `copy`, ...) answer a row
// of its class. `related_resultset` and `search_related` are not declared:
// their answer depends on which relationship the argument names.
// Declared, these answers are what a reader gets without the resultset's own
// body being solved.
fn overrides() {
    let rs = "DBIx::Class::ResultSet";
    let row_class = "DBIx::Class::Row";
    let row = #{ Operator: #{ RowOf: "Receiver" } };
    let rows = #{ Operator: #{ ListOf: row } };
    [
        #{ target: #{ Method: #{ class: rs, name: "search" } },
           return_type: #{ ByDemand: #{ list: rows, scalar: "Receiver" } },
           reason: "search yields its rows in list context, a same-row resultset in scalar" },
        #{ target: #{ Method: #{ class: rs, name: "search_rs" } },
           return_type: "Receiver",
           reason: "search_rs is a same-row resultset in any context" },
        #{ target: #{ Method: #{ class: rs, name: "all" } },
           return_type: #{ ByDemand: #{ list: rows, scalar: #{ Concrete: "Numeric" } } },
           reason: "all yields its rows in list context, their count in scalar" },
        #{ target: #{ Method: #{ class: rs, name: "populate" } },
           return_type: #{ ByDemand: #{ list: rows, scalar: #{ Concrete: "ArrayRef" } } },
           reason: "populate yields the created rows in list context, an arrayref of them in scalar" },
        #{ target: #{ Method: #{ class: rs, name: "find" } },
           return_type: row,
           reason: "find is one row of the resultset" },
        #{ target: #{ Method: #{ class: rs, name: "first" } },
           return_type: row,
           reason: "first is the resultset's first row" },
        #{ target: #{ Method: #{ class: rs, name: "single" } },
           return_type: row,
           reason: "single is the one row the condition matches" },
        #{ target: #{ Method: #{ class: rs, name: "next" } },
           return_type: row,
           reason: "next is the resultset's next row" },
        #{ target: #{ Method: #{ class: rs, name: "create" } },
           return_type: row,
           reason: "create is the row it inserted" },
        #{ target: #{ Method: #{ class: rs, name: "count" } },
           return_type: #{ Concrete: "Numeric" },
           reason: "count is a number" },
        #{ target: #{ Method: #{ class: rs, name: "page" } },
           return_type: "Receiver",
           reason: "page is a same-row resultset" },
        #{ target: #{ Method: #{ class: rs, name: "slice" } },
           return_type: "Receiver",
           reason: "slice is a same-row resultset" },
        #{ target: #{ Method: #{ class: rs, name: "search_literal" } },
           return_type: #{ ByDemand: #{ list: rows, scalar: "Receiver" } },
           reason: "search_literal is search over a literal condition" },
        #{ target: #{ Method: #{ class: rs, name: "search_like" } },
           return_type: #{ ByDemand: #{ list: rows, scalar: "Receiver" } },
           reason: "search_like is search over a like condition" },
        #{ target: #{ Method: #{ class: rs, name: "as_subselect_rs" } },
           return_type: "Receiver",
           reason: "as_subselect_rs is a same-row resultset over this one as a subquery" },
        #{ target: #{ Method: #{ class: rs, name: "reset" } },
           return_type: "Receiver",
           reason: "reset rewinds the resultset and returns it" },
        #{ target: #{ Method: #{ class: rs, name: "new_result" } },
           return_type: row,
           reason: "new_result is a new row of the resultset" },
        #{ target: #{ Method: #{ class: rs, name: "find_or_new" } },
           return_type: row,
           reason: "find_or_new is the row it found or a new one" },
        #{ target: #{ Method: #{ class: rs, name: "find_or_create" } },
           return_type: row,
           reason: "find_or_create is the row it found or inserted" },
        #{ target: #{ Method: #{ class: rs, name: "update_or_create" } },
           return_type: row,
           reason: "update_or_create is the row it updated or inserted" },
        #{ target: #{ Method: #{ class: rs, name: "update_or_new" } },
           return_type: row,
           reason: "update_or_new is the row it updated or a new one" },
        #{ target: #{ Method: #{ class: rs, name: "get_column" } },
           return_type: #{ ClassName: "DBIx::Class::ResultSetColumn" },
           reason: "get_column is a column of the resultset" },
        #{ target: #{ Method: #{ class: rs, name: "count_rs" } },
           return_type: #{ ClassName: "DBIx::Class::ResultSetColumn" },
           reason: "count_rs is the count column of a counting resultset" },
        #{ target: #{ Method: #{ class: rs, name: "pager" } },
           return_type: #{ ClassName: "DBIx::Class::ResultSet::Pager" },
           reason: "pager is the paged resultset's pager" },
        #{ target: #{ Method: #{ class: rs, name: "update_all" } },
           return_type: #{ Concrete: "Numeric" },
           reason: "update_all answers 1 once every row is done" },
        #{ target: #{ Method: #{ class: rs, name: "delete_all" } },
           return_type: #{ Concrete: "Numeric" },
           reason: "delete_all answers 1 once every row is done" },
        #{ target: #{ Method: #{ class: row_class, name: "insert" } },
           return_type: "Receiver",
           reason: "insert is the row, now stored" },
        #{ target: #{ Method: #{ class: row_class, name: "update" } },
           return_type: "Receiver",
           reason: "update is the row, now updated" },
        #{ target: #{ Method: #{ class: row_class, name: "delete" } },
           return_type: "Receiver",
           reason: "delete is the row, now deleted" },
        #{ target: #{ Method: #{ class: row_class, name: "set_columns" } },
           return_type: "Receiver",
           reason: "set_columns is the row it set" },
        #{ target: #{ Method: #{ class: row_class, name: "insert_or_update" } },
           return_type: "Receiver",
           reason: "insert_or_update is the row after insert or update" },
        #{ target: #{ Method: #{ class: row_class, name: "update_or_insert" } },
           return_type: "Receiver",
           reason: "update_or_insert is the row after update or insert" },
        #{ target: #{ Method: #{ class: row_class, name: "copy" } },
           return_type: "Receiver",
           reason: "copy is a new row of the same class" },
    ]
}

fn is_resultset_rel(verb) {
    verb == "has_many" || verb == "many_to_many"
}

fn is_row_rel(verb) {
    verb == "belongs_to" || verb == "has_one" || verb == "might_have"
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
            on_class: (),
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
            on_class: (),
            display: (),
            hide_in_outline: false,
            opaque_return: false,
        }
    }
}

fn on_match(pattern, m) {
    let out = [];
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

    if is_resultset_rel(verb) || is_row_rel(verb) {
        // names[0] is the accessor, names[1] (if present) the related class.
        let acc = names[0];
        let ret = ();
        if is_resultset_rel(verb) {
            // The related rows' resultset, the type `resultset('X')` has.
            ret = if names.len() >= 2 {
                #{ Parametric: #{ ResultSet: #{ base: "DBIx::Class::ResultSet", row: #{ Class: names[1][0] } } } }
            } else {
                #{ ClassName: "DBIx::Class::ResultSet" }
            };
        } else if names.len() >= 2 {
            ret = #{ ClassName: names[1][0] };
        }
        out += relationship_method(acc[0], acc[1], ret);
        return out;
    }

    out
}
