use super::*;

fn file(path: &str) -> CanonicalPath {
    CanonicalPath::fixture(path)
}

fn parsed(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    crate::build::builder::build(&parser.parse(source, None).unwrap(), source.as_bytes())
}

/// A project of `(path, source)`, rooted at `/p`.
fn graph(files: &[(&str, &str)]) -> Arc<LoadGraph> {
    let files = files.iter().map(|(p, s)| Arc::new(CachedModule::new(file(p), Arc::new(parsed(s))))).collect();
    Arc::new(LoadGraph::build(files, LoadRoots { workspace: Some("/p".into()), search: Arc::new(vec!["/p/lib".into()]) }))
}

fn loads(g: &LoadGraph, path: &str) -> Vec<String> {
    g.loaded_by(&file(path)).iter().map(|p| p.display().to_string()).collect()
}

fn together(g: &LoadGraph, a: &str, b: &str) -> bool {
    g.run_together(&file(a), &file(b))
}

#[test]
fn a_relative_path_loads_the_file_beside_the_loader() {
    let g = graph(&[
        ("/p/bind/index.cgi", "require './lib.pl'; do '../web-lib.pl';"),
        ("/p/bind/lib.pl", "1;"),
        ("/p/squid/lib.pl", "1;"),
        ("/p/web-lib.pl", "1;"),
        ("/p/squid/web-lib.pl", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/bind/index.cgi"), ["/p/bind/lib.pl", "/p/web-lib.pl"]);
}

#[test]
fn a_relative_path_falls_back_to_the_roots_then_to_any_file_so_named() {
    let g = graph(&[
        ("/p/bin/run.pl", "do 'conf.pl'; do 'lib/shared.pl'; do 'deep.pl';"),
        ("/p/conf.pl", "1;"),
        ("/p/t/conf.pl", "1;"),
        ("/p/lib/shared.pl", "1;"),
        ("/p/a/deep.pl", "1;"),
        ("/p/b/deep.pl", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/bin/run.pl"), ["/p/a/deep.pl", "/p/b/deep.pl", "/p/conf.pl", "/p/lib/shared.pl"]);
}

/// `prove` runs a module's tests from the module's folder, so a path that is
/// not beside the test is the nearest one above it, not its namesakes.
#[test]
fn a_relative_path_loads_the_nearest_file_above_the_loader() {
    let g = graph(&[
        ("/p/users/t/run.t", "do './save.cgi'; do '../users/list.cgi'; do 'index.cgi';"),
        ("/p/users/save.cgi", "1;"),
        ("/p/users/list.cgi", "1;"),
        ("/p/spam/save.cgi", "1;"),
        ("/p/spam/users/list.cgi", "1;"),
        ("/p/users/index.cgi", "1;"),
        ("/p/index.cgi", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/users/t/run.t"), ["/p/users/index.cgi", "/p/users/list.cgi", "/p/users/save.cgi"]);
}

#[test]
fn a_name_that_starts_unknown_is_looked_for_beside_the_loader_first() {
    let g = graph(&[
        ("/p/net/net-lib.pl", "do \"$os-conf.pl\"; do \"$os-more.pl\";"),
        ("/p/net/linux-conf.pl", "1;"),
        ("/p/net/bsd-conf.pl", "1;"),
        ("/p/disk/linux-conf.pl", "1;"),
        ("/p/disk/linux-more.pl", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/net/net-lib.pl"), ["/p/disk/linux-more.pl", "/p/net/bsd-conf.pl", "/p/net/linux-conf.pl"]);
}

#[test]
fn a_computed_path_loads_every_file_it_may_spell() {
    let g = graph(&[
        ("/p/fhem.pl", "my ($m) = @_; my $f = \"$attr{modpath}/FHEM/$m.pm\"; do $f; do \"$d/00_$n.pl\";"),
        ("/p/FHEM/10_Cul.pm", "1;"),
        ("/p/FHEM/lib/Deep.pm", "1;"),
        ("/p/FHEM/readme.txt", "1;"),
        ("/p/contrib/Cul.pm", "1;"),
        ("/p/x/00_a.pl", "1;"),
        ("/p/x/01_a.pl", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/fhem.pl"), ["/p/FHEM/10_Cul.pm", "/p/x/00_a.pl"]);
}

#[test]
fn a_module_loads_from_the_search_roots_first() {
    let g = graph(&[
        ("/p/bin/a.pl", "use Shop::Cart; require Tool;"),
        ("/p/t/a.t", "use lib 't/lib'; use Shop::Cart; use parent 'Shop::Base';"),
        ("/p/lib/Shop/Cart.pm", "1;"),
        ("/p/t/lib/Shop/Cart.pm", "1;"),
        ("/p/lib/Shop/Base.pm", "1;"),
        ("/p/FHEM/Tool.pm", "package main; 1;"),
    ]);
    assert_eq!(loads(&g, "/p/bin/a.pl"), ["/p/FHEM/Tool.pm", "/p/lib/Shop/Cart.pm"]);
    assert_eq!(loads(&g, "/p/t/a.t"), ["/p/lib/Shop/Base.pm", "/p/t/lib/Shop/Cart.pm"]);
}

#[test]
fn a_module_loads_from_a_computed_root_first() {
    let g = graph(&[
        ("/p/bin/a.pl", "use lib \"$Bin/../vendor/cpan\"; use Shop::Cart; use Shop::Base; do 'conf.pl';"),
        ("/p/lib/Shop/Cart.pm", "1;"),
        ("/p/vendor/cpan/Shop/Cart.pm", "1;"),
        ("/p/other/cpan/Shop/Cart.pm", "1;"),
        ("/p/lib/Shop/Base.pm", "1;"),
        ("/p/vendor/cpan/conf.pl", "1;"),
        ("/p/x/conf.pl", "1;"),
    ]);
    assert_eq!(loads(&g, "/p/bin/a.pl"), ["/p/lib/Shop/Base.pm", "/p/vendor/cpan/Shop/Cart.pm", "/p/vendor/cpan/conf.pl"]);
}

#[test]
fn an_absolute_path_loads_only_that_file() {
    let g = graph(&[("/p/a.pl", "do '/p/x/c.pl'; do '/etc/app/b.pl';"), ("/p/x/c.pl", "1;"), ("/p/b.pl", "1;")]);
    assert_eq!(loads(&g, "/p/a.pl"), ["/p/x/c.pl"]);
}

/// Two programs over one library: the library runs with either, and neither
/// program runs with the other.
#[test]
fn programs_that_share_a_library_stay_apart() {
    let g = graph(&[
        ("/p/a.pl", "require './common.pl'; require './a-only.pl';"),
        ("/p/b.pl", "require './common.pl';"),
        ("/p/common.pl", "1;"),
        ("/p/a-only.pl", "1;"),
        ("/p/alone.pl", "1;"),
    ]);
    assert!(together(&g, "/p/a.pl", "/p/common.pl"));
    assert!(together(&g, "/p/b.pl", "/p/common.pl"));
    assert!(together(&g, "/p/a-only.pl", "/p/common.pl"), "a.pl runs both");
    assert!(!together(&g, "/p/a.pl", "/p/b.pl"));
    assert!(!together(&g, "/p/a-only.pl", "/p/b.pl"));
    // Whichever of the two asks.
    assert!(together(&g, "/p/common.pl", "/p/a.pl"));
    assert!(!together(&g, "/p/b.pl", "/p/a.pl"));
    assert!(!together(&g, "/p/alone.pl", "/p/common.pl"));
    assert!(together(&g, "/p/alone.pl", "/p/alone.pl"));
    assert!(g.is_loaded(&file("/p/common.pl")) && !g.is_loaded(&file("/p/a.pl")));
}

#[test]
fn files_that_load_each_other_are_one_program() {
    let g = graph(&[
        ("/p/a.pl", "require './b.pl';"),
        ("/p/b.pl", "require './c.pl';"),
        ("/p/c.pl", "require './a.pl'; require './d.pl';"),
        ("/p/d.pl", "1;"),
        ("/p/e.pl", "require './d.pl';"),
    ]);
    assert!(together(&g, "/p/a.pl", "/p/c.pl"));
    assert!(together(&g, "/p/a.pl", "/p/d.pl"));
    assert!(!together(&g, "/p/a.pl", "/p/e.pl"));
}

#[test]
fn an_edited_file_loads_what_its_buffer_says() {
    let g = graph(&[("/p/a.pl", "1;"), ("/p/b.pl", "1;")]);
    assert!(!together(&g, "/p/a.pl", "/p/b.pl"));
    let now = g.as_edited(&file("/p/a.pl"), &parsed("require './b.pl';"));
    assert!(together(&now, "/p/a.pl", "/p/b.pl"));
    assert!(!together(&g, "/p/a.pl", "/p/b.pl"), "the shared graph is untouched");
    let new = g.as_edited(&file("/p/new.pl"), &parsed("require './b.pl';"));
    assert!(together(&new, "/p/new.pl", "/p/b.pl"));
    assert!(Arc::ptr_eq(&g, &g.as_edited(&file("/p/a.pl"), &parsed("2;"))));
}

/// Registration keeps the graph current: a saved load joins, its removal
/// parts, and an edit that loads nothing new rebuilds nothing.
#[test]
fn held_files_drop_the_graph_when_a_load_changes() {
    let held = HeldFiles::new(Arc::new(crate::index::module_index::ResolveQueue::new(false)));
    let put = |p: &str, s: &str| held.insert(Arc::new(CachedModule::new(file(p), Arc::new(parsed(s)))), FileRole::Workspace);
    let read = || held.graph(|_| true, &LoadRoots::default());
    put("/p/a.pl", "1;");
    put("/p/b.pl", "1;");
    let first = read();
    put("/p/a.pl", "sub f { 1 }");
    assert!(Arc::ptr_eq(&first, &read()));
    put("/p/a.pl", "require './b.pl';");
    assert!(together(&read(), "/p/a.pl", "/p/b.pl"));
    held.remove(&file("/p/b.pl"));
    assert!(!together(&read(), "/p/a.pl", "/p/b.pl"));
}

fn surely(g: &LoadGraph, asker: &str, files: &[&str]) -> bool {
    let files: Vec<_> = files.iter().map(|f| Arc::new(CachedModule::new(file(f), Arc::new(parsed(""))))).collect();
    g.always_runs_one_of(&file(asker), &files, Unseen::MayRun)
}

#[test]
fn a_file_is_surely_there_where_every_run_has_it() {
    let g = graph(&[
        ("/p/start.pl", "require './lib.pl'; do './extra.pl' if $ENV{EXTRA};"),
        ("/p/lib.pl", "sub lib { }"),
        ("/p/extra.pl", "sub extra { }"),
    ]);
    assert!(surely(&g, "/p/start.pl", &["/p/lib.pl"]));
    assert!(!surely(&g, "/p/start.pl", &["/p/extra.pl"]));
    // Its loader is there, and so is what the loader is sure to load.
    assert!(surely(&g, "/p/extra.pl", &["/p/start.pl"]));
    assert!(surely(&g, "/p/extra.pl", &["/p/lib.pl"]));
    assert!(!surely(&g, "/p/lib.pl", &["/p/extra.pl"]));
}

#[test]
fn a_load_that_may_not_run_is_only_maybe() {
    let sure = |line: &str| surely(&graph(&[("/p/a.pl", line), ("/p/x.pl", ""), ("/p/lib/X.pm", "package X;")]), "/p/a.pl", &["/p/x.pl", "/p/lib/X.pm"]);
    for line in [
        "do './x.pl';",
        "require './x.pl' or die;",
        "BEGIN { require './x.pl' }",
        "{ require './x.pl' }",
        "exit if $ARGV[0]; require './x.pl';",
        "sub f { use X; }",
        "eval { use X; 1 };",
        "require X;",
    ] {
        assert!(sure(line), "{line}");
    }
    for line in [
        "do './x.pl' if -e './x.pl';",
        "-e './x.pl' && do './x.pl';",
        "sub f { require './x.pl' }",
        "eval { require X; 1 };",
        "eval 'use X; 1';",
        "use if $] > 5, 'X';",
        "return 1 if $ENV{BARE}; require './x.pl';",
        "for my $f (@files) { require './x.pl' }",
        "require X unless $INC{'X.pm'};",
    ] {
        assert!(!sure(line), "{line}");
    }
}

#[test]
fn one_arm_of_a_branch_always_loads_its_file() {
    let files = |start: &'static str| graph(&[("/p/a.pl", start), ("/p/bsd.pl", ""), ("/p/linux.pl", "")]);
    let either = files("if ($^O eq 'linux') { require './linux.pl' } else { require './bsd.pl' }");
    assert!(surely(&either, "/p/a.pl", &["/p/linux.pl", "/p/bsd.pl"]));
    assert!(!surely(&either, "/p/a.pl", &["/p/linux.pl"]));
    let or_none = files("if ($^O eq 'linux') { require './linux.pl' } elsif ($^O eq 'bsd') { require './bsd.pl' }");
    assert!(!surely(&or_none, "/p/a.pl", &["/p/linux.pl", "/p/bsd.pl"]));
}

#[test]
fn a_name_the_source_leaves_open_may_be_a_file_that_is_not_here() {
    let g = graph(&[
        ("/p/a.pl", "do \"./$os-lib.pl\";"),
        ("/p/bsd-lib.pl", ""),
        ("/p/linux-lib.pl", "require './cron.pl';"),
        ("/p/cron.pl", ""),
    ]);
    assert!(!surely(&g, "/p/a.pl", &["/p/bsd-lib.pl", "/p/linux-lib.pl"]));
    // An install's own `solaris-lib.pl` may load `cron.pl` too.
    assert!(!surely(&g, "/p/cron.pl", &["/p/linux-lib.pl"]));
    assert!(surely(&g, "/p/cron.pl", &["/p/a.pl"]));
    // With the project's own files alone, one of the two it is.
    let held = |path: &str| Arc::new(CachedModule::new(file(path), Arc::new(parsed(""))));
    let known = |asker: &str, files: &[_]| g.always_runs_one_of(&file(asker), files, Unseen::LeftOut);
    assert!(known("/p/a.pl", &[held("/p/bsd-lib.pl"), held("/p/linux-lib.pl")]));
    assert!(!known("/p/a.pl", &[held("/p/linux-lib.pl")]));
    assert!(known("/p/cron.pl", &[held("/p/linux-lib.pl")]));
}

#[test]
fn a_folder_the_source_leaves_open_may_be_one_that_is_not_here() {
    let g = |load: &str| graph(&[("/p/a.pl", load), ("/p/acme/hooks.pl", "")]);
    let site = g("do \"$ENV{SITE}/hooks.pl\";");
    assert!(!surely(&site, "/p/a.pl", &["/p/acme/hooks.pl"]));
    let held = Arc::new(CachedModule::new(file("/p/acme/hooks.pl"), Arc::new(parsed(""))));
    assert!(site.always_runs_one_of(&file("/p/a.pl"), &[held], Unseen::LeftOut));
    assert!(surely(&g("do './acme/hooks.pl';"), "/p/a.pl", &["/p/acme/hooks.pl"]));
}

#[test]
fn a_buffer_answers_by_the_loads_it_has_now() {
    let g = graph(&[("/p/a.pl", "require './x.pl';"), ("/p/x.pl", "")]);
    assert!(surely(&g, "/p/a.pl", &["/p/x.pl"]));
    let edited = g.as_edited(&file("/p/a.pl"), &parsed("require './x.pl' if $x;"));
    assert!(!surely(&edited, "/p/a.pl", &["/p/x.pl"]));
}

/// Webmin's modules, read with the plugin that says which files each `do`
/// of theirs may run.
fn webmin(files: &[(&str, &str)]) -> LoadGraph {
    let plugin = include_str!("../../../corpus/house/Webmin/module-loads.rhai");
    let mut plugins = crate::build::plugin::PluginRegistry::new();
    let engine = Arc::new(crate::build::plugin::rhai_host::make_engine());
    plugins.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin, engine).unwrap()));
    let plugins = Arc::new(plugins);
    let read = |source: &str| {
        let tree = crate::build::builder::create_parser().parse(source, None).unwrap();
        Arc::new(crate::build::builder::build_with_plugins(&tree, source.as_bytes(), Arc::clone(&plugins)))
    };
    let files = files.iter().map(|(p, s)| Arc::new(CachedModule::new(file(p), read(s)))).collect();
    LoadGraph::build(files, LoadRoots { workspace: Some("/p".into()), search: Arc::default() })
}

#[test]
fn a_plugin_says_which_files_of_its_own_folder_may_run() {
    let lib = "foreach $m (keys %modules) { do \"$m.pl\"; }";
    let g = webmin(&[
        ("/p/apache/apache-lib.pl", lib),
        ("/p/apache/mod_dav.pl", ""),
        ("/p/apache/mod_ssl.pl", ""),
        ("/p/apache/core.pl", ""),
        ("/p/apache/cgi.pl", ""),
        ("/p/apache/old/mod_dav.pl", ""),
        ("/p/proftpd/mod_ls.pl", ""),
    ]);
    assert_eq!(loads(&g, "/p/apache/apache-lib.pl"), ["/p/apache/core.pl", "/p/apache/mod_dav.pl", "/p/apache/mod_ssl.pl"]);
    // Nothing beside it is so named, and no other folder's file stands in.
    let g = webmin(&[("/p/inetd/inetd-lib.pl", lib), ("/p/apache/mod_dav.pl", ""), ("/p/apache/core.pl", "")]);
    assert_eq!(loads(&g, "/p/inetd/inetd-lib.pl"), Vec::<String>::new());
}

#[test]
fn each_webmin_module_names_its_own_files() {
    let g = webmin(&[
        ("/p/proftpd/proftpd-lib.pl", "do $f;"),
        ("/p/proftpd/mod_ls.pl", ""),
        ("/p/proftpd/log_parser.pl", ""),
        ("/p/inetd/inetd-lib.pl", "do $lib;"),
        ("/p/inetd/inetd-generic-lib.pl", ""),
        ("/p/inetd/log_parser.pl", ""),
        ("/p/pam/edit_mod.cgi", "do \"./$module.pl\";"),
        ("/p/pam/pam_unix.so.pl", ""),
        ("/p/pam/template.pl", ""),
    ]);
    assert_eq!(loads(&g, "/p/proftpd/proftpd-lib.pl"), ["/p/proftpd/mod_ls.pl"]);
    assert_eq!(loads(&g, "/p/inetd/inetd-lib.pl"), ["/p/inetd/inetd-generic-lib.pl"]);
    assert_eq!(loads(&g, "/p/pam/edit_mod.cgi"), ["/p/pam/pam_unix.so.pl"]);
}

#[test]
fn a_file_a_plugin_says_may_run_is_only_maybe_there() {
    let g = webmin(&[("/p/apache/apache-lib.pl", "do \"$m.pl\";"), ("/p/apache/mod_dav.pl", ""), ("/p/apache/core.pl", "")]);
    assert!(surely(&g, "/p/apache/mod_dav.pl", &["/p/apache/apache-lib.pl"]));
    assert!(!surely(&g, "/p/apache/apache-lib.pl", &["/p/apache/mod_dav.pl"]));
    // Its name has no gap, and it may be passed over all the same.
    assert!(!surely(&g, "/p/apache/apache-lib.pl", &["/p/apache/core.pl"]));
}
