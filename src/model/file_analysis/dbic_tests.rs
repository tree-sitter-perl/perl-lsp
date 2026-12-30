//! What a DBIC project's code means, read as an editor reads it: a schema, its
//! result classes and the calling code in files of their own, over bodiless
//! stubs of DBIC. Every answer comes from the dbic plugin's declarations;
//! core knows no resultset.

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::Point;

use crate::index::module_index::ModuleIndex;
use crate::index::open_docs::{FileKey, OpenDocs};
use crate::index::resolve::{resolve, OverrideScope};
use crate::util::canonical_path::CanonicalPath;

const SCHEMA: &str = "package My::Schema;
use base 'DBIx::Class::Schema';
__PACKAGE__->load_namespaces;
1;
";
const ARTIST: &str = "package My::Schema::Result::Artist;
use base 'DBIx::Class::Core';
__PACKAGE__->table('artist');
__PACKAGE__->add_columns(
    name  => { data_type => 'varchar' },
    email => { data_type => 'varchar' },
);
__PACKAGE__->has_many(cds => 'My::Schema::Result::CD');
sub latest { my ($self) = @_; my $title = $self->cds->first->title; return $title }
1;
";
const CD: &str = "package My::Schema::Result::CD;
use base 'DBIx::Class::Core';
__PACKAGE__->table('cd');
__PACKAGE__->add_columns(title => { data_type => 'varchar' });
__PACKAGE__->belongs_to(artist => 'My::Schema::Result::Artist');
1;
";
const CD_SET: &str = "package My::Schema::ResultSet::CD;
use base 'DBIx::Class::ResultSet';
sub cheap { my ($self) = @_; return $self->search({ title => 'x' }) }
1;
";
/// What the calling code starts with; its second line is row 2.
const CONNECT: &str = "use My::Schema;\nmy $schema = My::Schema->connect('dbi:SQLite:x');\n";

fn build(source: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// DBIC's stubs and the project's files, each at the path its package says.
fn project(files: &[&str]) -> ModuleIndex {
    let idx = crate::index::module_index::stub_index::with_dbic_stubs();
    for source in files {
        let package = source.trim_start().strip_prefix("package ").unwrap().split(';').next().unwrap();
        let path = PathBuf::from(format!("/shop/{}.pm", package.replace("::", "/")));
        idx.register_workspace_module(path, Arc::new(build(source)));
    }
    idx
}

fn shop() -> ModuleIndex {
    project(&[SCHEMA, ARTIST, CD, CD_SET])
}

/// What an editor shows of each variable at the end of `code`.
fn shown_in(idx: &ModuleIndex, code: &str, vars: &[&str]) -> Vec<String> {
    let fa = build(code);
    let end = crate::model::witnesses::ReadPoint::position(Point::new(code.matches('\n').count(), 0));
    vars.iter()
        .map(|var| {
            fa.variable_type_whole(var, end, Some(idx))
                .and_then(|t| fa.shown(t, Some(idx)))
                .map_or("unknown".to_string(), format_inferred_type)
        })
        .collect()
}

fn shown(body: &str, vars: &[&str]) -> Vec<String> {
    shown_in(&shop(), &format!("{CONNECT}{body}"), vars)
}

fn point_of(source: &str, needle: &str) -> Point {
    let byte = source.find(needle).unwrap_or_else(|| panic!("{needle:?} not in:\n{source}"));
    let line = source[..byte].rfind('\n').map_or(0, |i| i + 1);
    Point::new(source[..byte].matches('\n').count(), byte - line)
}

/// Where goto-definition goes from the first character of `needle`, as
/// `file:row`.
fn definition_in(idx: &ModuleIndex, code: &str, needle: &str) -> Vec<String> {
    let store = OpenDocs::new();
    let fa = build(code);
    let key = FileKey::Path(CanonicalPath::fixture(PathBuf::from("/shop/main.pl")));
    resolve(&store, &fa, key, point_of(code, needle), Some(idx), OverrideScope::default())
        .with_source(code)
        .definitions()
        .iter()
        .map(|d| match &d.key {
            FileKey::Path(p) => format!("{}:{}", p.file_name().unwrap().to_string_lossy(), d.span.start.row),
            FileKey::Url(u, _) => u.to_string(),
        })
        .collect()
}

fn definition(body: &str, needle: &str) -> Vec<String> {
    definition_in(&shop(), &format!("{CONNECT}{body}"), needle)
}

const ARTISTS: &str = "DBIx::Class::ResultSet<My::Schema::Result::Artist>";
const ARTIST_ROW: &str = "My::Schema::Result::Artist";

#[test]
fn a_source_is_named_by_its_last_name_or_its_class() {
    let body = "my $a = $schema->resultset('Artist');\nmy $b = $schema->resultset('My::Schema::Result::Artist');\n\
                my $name = 'Artist';\nmy $c = $schema->resultset($name);\n";
    assert_eq!(shown(body, &["$a", "$b", "$c"]), [ARTISTS, ARTISTS, ARTISTS]);
}

#[test]
fn a_write_that_names_no_slot_leaves_a_resultset_its_rows() {
    // What Class::Accessor::Grouped's `set_simple` does, on a parent of every resultset.
    let base = "package DBIx::Class;\nsub set_simple { my ($self, $name, $v) = @_; $self->{$name} = $v }\n1;\n";
    let set = "package DBIx::Class::ResultSet;\nuse base 'DBIx::Class';\nsub search {}\n1;\n";
    let idx = project(&[base, set, SCHEMA, ARTIST, CD, CD_SET]);
    let code = format!("{CONNECT}my $a = $schema->resultset('Artist');\nmy $b = $a->first;\n");
    assert_eq!(shown_in(&idx, &code, &["$a", "$b"]), [ARTISTS, ARTIST_ROW]);
}

#[test]
fn a_name_no_source_has_is_unknown() {
    let body = "my $a = $schema->resultset('Nobody');\nmy $b = $schema->frobnicate('Artist');\n";
    assert_eq!(shown(body, &["$a", "$b"]), ["unknown", "unknown"]);
}

#[test]
fn a_nested_result_class_is_named_by_what_follows_result() {
    let till = "package My::Schema::Result::Shop::Till;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->table('till');\n1;\n";
    let code = format!("{CONNECT}my $a = $schema->resultset('Shop::Till')->first;\n");
    assert_eq!(shown_in(&project(&[SCHEMA, till]), &code, &["$a"]), ["My::Schema::Result::Shop::Till"]);
}

#[test]
fn source_name_renames_a_source() {
    let painter = "package My::Schema::Result::Artist;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->source_name('Painter');\n1;\n";
    let code = format!("{CONNECT}my $a = $schema->resultset('Painter')->first;\n");
    assert_eq!(shown_in(&project(&[SCHEMA, painter]), &code, &["$a"]), [ARTIST_ROW]);
}

/// Two schemas may each have an `Artist`: a schema looks among its own first.
#[test]
fn each_schema_finds_its_own_source() {
    let other = "package Old::Schema;\nuse base 'DBIx::Class::Schema';\n__PACKAGE__->load_namespaces;\n1;\n";
    let other_artist = "package Old::Schema::Result::Artist;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->table('artist');\n1;\n";
    let code = "my $a = My::Schema->connect->resultset('Artist')->first;\nmy $b = Old::Schema->connect->resultset('Artist')->first;\n";
    assert_eq!(
        shown_in(&project(&[SCHEMA, ARTIST, other, other_artist]), code, &["$a", "$b"]),
        [ARTIST_ROW, "Old::Schema::Result::Artist"]
    );
}

/// A schema may load a namespace nested in its own
/// (`result_namespace => 'Auth::Result'`). Its sources are that schema's, not
/// another's of the name, and one in the schema's own namespace comes first.
#[test]
fn a_nested_namespaces_sources_are_the_schemas_around_it() {
    let schema = |name: &str| format!("package {name};\nuse base 'DBIx::Class::Schema';\n__PACKAGE__->load_namespaces(result_namespace => ['Result', 'Auth::Result']);\n1;\n");
    let row = |name: &str| format!("package {name};\nuse base 'DBIx::Class::Core';\n__PACKAGE__->table('t');\n1;\n");
    let files = [
        schema("Big::Main"),
        schema("Big::Hub"),
        row("Big::Main::Auth::Result::User"),
        row("Big::Hub::Auth::Result::User"),
        row("Big::Hub::Auth::Result::Role"),
        row("Big::Hub::Result::Role"),
    ];
    let code = "my $main = Big::Main->connect->resultset('User')->first;\nmy $hub = Big::Hub->connect->resultset('User')->first;\nmy $role = Big::Hub->connect->resultset('Role')->first;\n";
    assert_eq!(
        shown_in(&project(&files.each_ref().map(String::as_str)), code, &["$main", "$hub", "$role"]),
        ["Big::Main::Auth::Result::User", "Big::Hub::Auth::Result::User", "Big::Hub::Result::Role"]
    );
}

/// An object nothing types is not taken for a schema for calling `resultset`.
#[test]
fn an_unknown_object_is_no_schema() {
    let code = "my ($schema) = @ARGV_OBJECTS;\nmy $a = $schema->resultset('Artist');\nmy $b = $a->first;\n";
    assert_eq!(shown_in(&shop(), code, &["$a", "$b"]), ["unknown", "unknown"]);
}

/// The arms key DBIC's own classes, which hold them: a project whose DBIC is
/// installed nowhere is told nothing.
#[test]
fn an_uninstalled_dbic_states_nothing() {
    let idx = ModuleIndex::new_for_test();
    for (path, source) in [("/shop/My/Schema.pm", SCHEMA), ("/shop/Artist.pm", ARTIST)] {
        idx.register_workspace_module(PathBuf::from(path), Arc::new(build(source)));
    }
    let code = format!("{CONNECT}my $a = $schema->resultset('Artist')->first;\n");
    assert_eq!(shown_in(&idx, &code, &["$a"]), ["unknown"]);
}

#[test]
fn connect_and_its_kin_are_the_schema_they_are_called_on() {
    let body = "my $a = $schema->clone;\nmy $b = My::Schema->connection('dbi:SQLite:y');\n";
    assert_eq!(shown(body, &["$schema", "$a", "$b"]), ["My::Schema", "My::Schema", "My::Schema"]);
}

#[test]
fn a_verb_answers_by_what_the_caller_takes() {
    let body = "my $rs = $schema->resultset('Artist');\n\
                my $a = $rs->search({ name => 'x' });\nmy ($b) = $rs->search({ name => 'x' });\n\
                my ($c, $d) = $rs->all;\nmy $n = $rs->all;\nmy ($whole) = $rs;\n";
    assert_eq!(
        shown(body, &["$a", "$b", "$c", "$d", "$n", "$whole"]),
        [ARTISTS, "Hopefully<My::Schema::Result::Artist>", "Hopefully<My::Schema::Result::Artist>", "Hopefully<My::Schema::Result::Artist>", "Numeric", ARTISTS]
    );
}

#[test]
fn a_one_row_verb_answers_a_row() {
    let body = "my $rs = $schema->resultset('Artist');\n\
                my $a = $rs->find(1);\nmy $b = $rs->first;\nmy $c = $rs->single;\nmy $d = $rs->next;\n\
                my $e = $rs->create({});\nmy $f = $rs->new_result({});\nmy $g = $rs->find_or_new({});\n\
                my $h = $rs->find_or_create({});\nmy $i = $rs->update_or_create({});\nmy $j = $rs->update_or_new({});\n";
    assert_eq!(shown(body, &["$a", "$b", "$c", "$d", "$e", "$f", "$g", "$h", "$i", "$j"]), [ARTIST_ROW; 10]);
}

/// A verb called through a reference to it reads the resultset it is handed.
#[test]
fn a_verb_called_through_a_reference_answers_a_row() {
    let body = "my $find = \\&DBIx::Class::ResultSet::find;\nmy $a = $find->($schema->resultset('Artist'), 1);\n";
    assert_eq!(shown(body, &["$a"]), [ARTIST_ROW]);
}

#[test]
fn a_narrowing_verb_answers_the_same_rows() {
    let body = "my $rs = $schema->resultset('Artist');\n\
                my $a = $rs->search_rs({});\nmy $b = $rs->page(2);\nmy $c = $rs->slice(0, 9);\n\
                my $d = $rs->as_subselect_rs;\nmy $e = $rs->search_literal('1 = 1');\nmy $f = $rs->reset;\n";
    assert_eq!(shown(body, &["$a", "$b", "$c", "$d", "$e", "$f"]), [ARTISTS; 6]);
}

#[test]
fn a_counting_verb_answers_a_number_and_a_column_verb_a_column() {
    let body = "my $rs = $schema->resultset('Artist');\n\
                my $a = $rs->count;\nmy $b = $rs->delete_all;\nmy $c = $rs->get_column('name');\n\
                my $d = $rs->count_rs;\nmy $e = $rs->pager;\n";
    assert_eq!(
        shown(body, &["$a", "$b", "$c", "$d", "$e"]),
        ["Numeric", "Numeric", "DBIx::Class::ResultSetColumn", "DBIx::Class::ResultSetColumn", "DBIx::Class::ResultSet::Pager"]
    );
}

/// `DBIx::Class::Core` loads `DBIx::Class::Row`, whose writes answer the row.
#[test]
fn a_rows_writes_answer_the_row() {
    let body = "my $r = $schema->resultset('Artist')->find(1);\n\
                my $a = $r->insert;\nmy $b = $r->update({ name => 'y' });\nmy $c = $r->delete;\n\
                my $d = $r->copy;\nmy $e = $r->set_columns({});\n";
    assert_eq!(shown(body, &["$a", "$b", "$c", "$d", "$e"]), [ARTIST_ROW; 5]);
}

#[test]
fn a_relationship_answers_the_related_rows() {
    let body = "my $artist = $schema->resultset('Artist')->find(1);\nmy $a = $artist->cds;\n\
                my $b = $a->first;\nmy $c = $b->artist;\nmy $d = $artist->search_related('cds');\n\
                my $e = $artist->related_resultset('cds');\n";
    let cds = "DBIx::Class::ResultSet<My::Schema::Result::CD>";
    assert_eq!(shown(body, &["$a", "$b", "$c", "$e"]), [cds, "My::Schema::Result::CD", ARTIST_ROW, cds]);
}

/// A resultset class of its own is the resultset, and its methods keep the rows.
#[test]
fn a_custom_resultset_keeps_its_class_and_its_rows() {
    let body = "my $a = $schema->resultset('CD');\nmy $b = $a->cheap;\nmy $c = $b->first;\n";
    let cds = "My::Schema::ResultSet::CD<My::Schema::Result::CD>";
    assert_eq!(shown(body, &["$a", "$b", "$c"]), [cds, cds, "My::Schema::Result::CD"]);
    assert_eq!(definition(body, "cheap"), ["CD.pm:2"]);
}

/// The keys of a condition or a row's values are the row's columns, however
/// the resultset was reached.
#[test]
fn a_verbs_keys_are_the_rows_columns() {
    let rs = "$schema->resultset('Artist')";
    for body in [
        format!("{rs}->search({{ email => 'x' }});\n"),
        format!("my $rs = {rs};\n$rs->search({{ email => 'x' }});\n"),
        format!("{rs}->search({{ name => 'x' }})->search({{ email => 'x' }});\n"),
        format!("{rs}->find({{ email => 'x' }});\n"),
        format!("{rs}->create({{ email => 'x' }});\n"),
        format!("my $rs = {rs};\n$rs->SUPER::search({{ email => 'x' }});\n"),
        format!("{rs}->first->update({{ email => 'x' }});\n"),
    ] {
        assert_eq!(definition(&body, "email =>"), ["Artist.pm:5"], "{body}");
    }
}

#[test]
fn a_key_that_is_no_column_goes_nowhere() {
    let rs = "$schema->resultset('Artist')";
    for body in [
        format!("{rs}->search({{ no_such => 1 }});\n"),
        // the attributes, not the condition
        format!("{rs}->search({{}}, {{ no_such => 1 }});\n"),
        "$schema->frobnicate('Artist')->search({ no_such => 1 });\n".to_string(),
    ] {
        assert!(definition(&body, "no_such").is_empty(), "{body}");
    }
}

/// `$rs->SUPER::search` looks the method up above the writing package,
/// which here has nothing above it.
#[test]
fn a_super_call_does_not_dispatch_on_the_resultset() {
    let fa = build(&format!("{CONNECT}my $rs = $schema->resultset('Artist');\n$rs->SUPER::search({{ name => 'x' }});\n"));
    let call = fa.refs().every().find(|r| r.target_name == "SUPER::search").expect("the call");
    assert!(fa.receiver_classes(call, Some(&shop()), ReceiverPolicy::Navigate).is_empty());
}

#[test]
fn a_rows_accessor_is_its_column() {
    let rs = "$schema->resultset('Artist')";
    for body in [
        format!("{rs}->find(1)->email;\n"),
        format!("{rs}->search({{}})->first->email;\n"),
        format!("{rs}->create({{}})->email;\n"),
        format!("my ($a) = {rs}->all;\n$a->email;\n"),
        format!("{rs}->first->cds->first->artist->email;\n"),
    ] {
        assert_eq!(definition(&body, "email;"), ["Artist.pm:5"], "{body}");
    }
}

/// DBIC keeps columns behind `_column_data`: `$row->{name}` is undef there.
#[test]
fn a_rows_slot_is_not_its_column() {
    assert!(definition("my $row = $schema->resultset('Artist')->find(1);\nmy $n = $row->{name};\n", "name};").is_empty());
}

#[test]
fn a_resultset_does_not_answer_its_rows_accessors() {
    assert!(definition("$schema->resultset('Artist')->email;\n", "email;").is_empty());
}

/// In the result class's own file, off its own relationship.
#[test]
fn a_result_classs_own_method_reads_its_relationships() {
    assert_eq!(definition_in(&shop(), ARTIST, "title; return"), ["CD.pm:3"]);
}

/// The keys of a condition and the accessors of a row, across files; never the
/// attributes beside the condition, nor a slot of the row.
#[test]
fn renaming_a_column_rewrites_its_keys_and_accessors() {
    let idx = shop();
    let search = "$rs->search({ email => 'x' }, { email => 1 })->first->email;";
    let code = format!("{CONNECT}my $rs = $schema->resultset('Artist');\n{search}\nmy $row = $rs->first;\n$row->{{email}};\n");
    idx.register_workspace_module(PathBuf::from("/shop/main.pl"), Arc::new(build(&code)));
    let store = OpenDocs::new();
    let artist = build(ARTIST);
    let key = FileKey::Path(CanonicalPath::fixture(PathBuf::from("/shop/My/Schema/Result/Artist.pm")));
    let mut edits: Vec<(String, usize, usize)> = resolve(&store, &artist, key, point_of(ARTIST, "email"), Some(&idx), OverrideScope::default())
        .with_source(ARTIST)
        .rename_edits("mail")
        .expect("a column renames")
        .iter()
        .map(|(at, _)| match &at.key {
            FileKey::Path(p) => (p.file_name().unwrap().to_string_lossy().to_string(), at.span.start.row, at.span.start.column),
            FileKey::Url(u, _) => (u.to_string(), 0, 0),
        })
        .collect();
    edits.sort();
    assert_eq!(
        edits,
        [
            ("Artist.pm".to_string(), 5, 4),
            ("main.pl".to_string(), 3, search.find("email").unwrap()),
            ("main.pl".to_string(), 3, search.rfind("email").unwrap()),
        ]
    );
}

/// Another plugin says what the schema is where the code does not: `$c->db`
/// is `My::Schema`, though `MyApp` declares no `db`.
#[test]
fn another_plugin_may_name_the_schema() {
    let app = "package MyApp;\nuse base 'Catalyst';\n1;\n";
    let code = "my $c = bless {}, 'MyApp';\nmy $a = $c->db->resultset('Artist')->first;\n";
    assert_eq!(shown_in(&project(&[SCHEMA, ARTIST, app]), code, &["$a"]), ["unknown"]);

    let plugin = r#"
        fn id() { "my-app" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { ["Always"] }
        fn overrides() {
            [ #{ target: #{ Method: #{ class: "MyApp", name: "db" } }, returns: "My::Schema->connect", reason: "the app's schema" } ]
        }
    "#;
    let mut registry = crate::build::plugin::PluginRegistry::new();
    let engine = Arc::new(crate::build::plugin::rhai_host::make_engine());
    registry.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin, engine).expect("the plugin loads")));
    let idx = project(&[SCHEMA, ARTIST]);
    let tree = crate::build::builder::create_parser().parse(app, None).unwrap();
    let app = crate::build::builder::build_with_plugins(&tree, app.as_bytes(), Arc::new(registry));
    idx.register_workspace_module(PathBuf::from("/shop/MyApp.pm"), Arc::new(app));
    assert_eq!(shown_in(&idx, code, &["$a"]), [ARTIST_ROW]);
}

/// A Mojolicious helper hands the resultset on, however its callback is
/// spelled and whichever file the caller is in.
#[test]
fn a_mojo_helper_hands_the_resultset_on() {
    let controller = "package MyApp::Controller::X;\nuse Mojo::Base 'Mojolicious::Controller';\nsub action {\n    my $c = shift;\n    CALL->search({ email => 'x' });\n}\n1;\n";
    for (helper, call) in [
        ("$app->helper(artists => sub { my $name = 'Artist'; return $schema->resultset($name) });", "$c->artists"),
        ("my $body = sub { return $schema->resultset('Artist') };\n$app->helper(artists => $body);", "$c->artists"),
        ("$app->helper('db.artists' => sub { return $schema->resultset('Artist') });", "$c->db->artists"),
        ("sub artists_of { return $schema->resultset('Artist') }\n$app->helper(artists => \\&MyApp::artists_of);", "$c->artists"),
    ] {
        let app = format!("package MyApp;\nuse Mojo::Base 'Mojolicious';\nuse My::Schema;\nmy $app;\nmy $schema = My::Schema->connect;\n{helper}\n1;\n");
        let code = controller.replace("CALL", call);
        let idx = project(&[SCHEMA, ARTIST, &app]);
        assert_eq!(definition_in(&idx, &code, "email"), ["Artist.pm:5"], "{helper}");
        // the same in one file
        let idx = project(&[SCHEMA, ARTIST]);
        assert_eq!(definition_in(&idx, &format!("{app}{code}"), "email"), ["Artist.pm:5"], "{helper} in one file");
    }
}
