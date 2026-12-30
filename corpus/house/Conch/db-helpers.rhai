// House plugin for Conch (pinned in corpus/bootstrap.sh).
//
// Conch::Plugin::Database registers two helpers for each source of the
// schema, named after the plural of its table:
//
//   my $plural = noun($source_name)->plural;      # Lingua::EN::Inflexion
//   $app->helper('db_'.$plural,    sub ($c) { ... });
//   $app->helper('db_ro_'.$plural, sub ($c) { ... });
//
// Each result class writes its table's name out, so the pair is declared
// there: a misspelled `$c->db_buidls` is still reported, and goto-def lands on
// the table's line.
//
// Every table at the pin takes a plain `s`. One that doesn't (`category`)
// needs its plural said here.
//
// Conch::DB also files each source again under its table's name, in a loop at
// run time, so `$schema->resultset('build')` is `resultset('Build')`. The dbic
// plugin looks a schema's sources up on `DBIx::Class::Sources::<schema>`, and
// the table's name is said there.

fn id() { "house-conch-db-helpers" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ ClassIsa: "Conch::DB::Result" } ] }

fn patterns() {
    [
        #{
            name: "table",
            query: `
(method_call_expression
  method: (_) @verb
  arguments: (_) @table
  (#eq? @verb "table"))
`,
            projections: #{ table: ["str"] },
            expect: [
                #{ src: "__PACKAGE__->table('build');", matches: 1 },
                #{ src: "__PACKAGE__->add_columns('id');", matches: 0 },
            ],
        }
    ]
}

// Conch::DB is the one schema here. These three hold it where no code in
// reach says so: the source of a resultset, an attribute the caller fills in,
// and the first parameter of the database utilities.
fn overrides() {
    ["DBIx::Class::ResultSource", "Conch::LegacyValidationSystem"].map(|class| #{
        target: #{ Method: #{ class: class, name: "schema" } },
        returns: "Conch::DB->connect",
        reason: "Conch has one schema",
    })
}

fn param_types() {
    ["get_postgres_version", "get_migration_level", "initialize_db", "migrate_db",
     "create_validation_plans"].map(|name| #{
        in_role: "Conch::DB::Util", method: name, param: #{ from_start: 0 }, type: "Conch::DB->connect",
    })
}

fn on_match(pattern, m) {
    let table = m.captures.table;
    let class = m["package"];
    if table.str == () || class == () { return []; }
    let source = class.split("::").pop();
    let rows = "Conch::DB->resultset('" + source + "')";
    let out = [ method(#{ Class: "DBIx::Class::Sources::Conch::DB" }, table.str, m, "$_[0]->" + source) ];
    for prefix in ["db_", "db_ro_"] {
        out += method(#{ Rail: "mojo-app" }, prefix + table.str + "s", m, rows);
    }
    out
}

fn method(owner, name, m, code) {
    #{
        Method: #{
            name: name,
            span: m.span,
            selection_span: m.captures.table.span,
            params: [],
            is_method: true,
            return_type: code,
            doc: (),
            owner: owner,
            display: if owner.Rail != () { "Helper" } else { () },
            hide_in_outline: false,
        }
    }
}
