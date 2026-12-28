//! Test fixtures: an index holding bodiless stubs of installed modules.

use super::ModuleIndex;
use std::sync::Arc;

/// Register `source`, built with the bundled plugins, as the installed copy
/// of `module`.
pub(crate) fn insert_source(idx: &ModuleIndex, module: &str, source: &str) {
    let tree = crate::build::builder::create_parser().parse(source, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, source.as_bytes(), crate::build::plugin::plugin_registry(crate::model::conventions::PERL_LANGUAGE));
    idx.insert_cache(
        module,
        Some(Arc::new(crate::model::file_analysis::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{module}.pm"))),
            Arc::new(fa),
        ))),
    );
}

/// The Mojolicious classes a route chain walks, as bodiless stubs: what
/// they answer comes from the mojo-routes plugin's facts, which live in
/// each class's own file.
pub(crate) fn with_mojo_stubs() -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    for (module, source) in [
        ("Mojolicious", "package Mojolicious;\nsub routes {}\nsub helper {}\n1;\n"),
        ("Mojolicious::Controller", "package Mojolicious::Controller;\nsub routes {}\n1;\n"),
        ("Mojolicious::Routes", "package Mojolicious::Routes;\nuse parent 'Mojolicious::Routes::Route';\n1;\n"),
        (
            "Mojolicious::Routes::Route",
            "package Mojolicious::Routes::Route;\nsub get {}\nsub post {}\nsub any {}\nsub under {}\nsub to {}\nsub name {}\n1;\n",
        ),
    ] {
        insert_source(&idx, module, source);
    }
    idx
}


/// `DBIx::Class::Schema`, `DBIx::Class::ResultSet` and a result's base
/// classes as bodiless stubs: what their verbs return comes from the dbic
/// plugin's facts, which live in the class's own file.
pub(crate) fn with_dbic_stubs() -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    insert_source(
        &idx,
        "DBIx::Class::ResultSet",
        "package DBIx::Class::ResultSet;\nsub search {}\nsub search_rs {}\nsub all {}\nsub populate {}\n1;\n",
    );
    insert_source(
        &idx,
        "DBIx::Class::Core",
        "package DBIx::Class::Core;\nuse base qw/DBIx::Class/;\n__PACKAGE__->load_components(qw/Relationship PK Row/);\n1;\n",
    );
    insert_source(&idx, "DBIx::Class::Schema", "package DBIx::Class::Schema;\nuse base 'DBIx::Class';\nsub connect {}\nsub resultset {}\n1;\n");
    insert_source(&idx, "DBIx::Class::Row", "package DBIx::Class::Row;\nsub insert {}\nsub update {}\n1;\n");
    idx
}
