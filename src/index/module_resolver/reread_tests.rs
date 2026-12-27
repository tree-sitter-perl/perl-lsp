use crate::index::module_index::{IndexCore, ModuleIndex};
use crate::model::file_analysis::{format_type_shape, CachedModule, CrossFileLookup, PrototypeRow};
use crate::util::canonical_path::{CanonicalPath, WorkspaceRoot};
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::Point;

/// A project at `proj` with `inc` its one search root, served by a resolver
/// thread.
struct Project {
    base: PathBuf,
    idx: ModuleIndex,
}

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let base = std::env::temp_dir().join(format!("reread-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(base.join("inc")).unwrap();
        std::fs::create_dir_all(base.join("proj")).unwrap();
        let base = CanonicalPath::resolve(base).into_path_buf();
        for (at, text) in files {
            std::fs::write(base.join(at), text).unwrap();
        }
        let idx = Self::started(&base);
        Project { base, idx }
    }

    fn started(base: &std::path::Path) -> ModuleIndex {
        let idx = ModuleIndex::new_for_test();
        idx.set_search_roots_for_test(&[base.join("inc")]);
        idx.set_workspace_root(Some(&WorkspaceRoot::resolve(base.join("proj"))));
        idx
    }

    /// Index the project and settle.
    fn walked(self) -> Self {
        super::index_workspace_with_index(&self.base.join("proj"), &self.idx, None, None);
        self.idx.wait_idle();
        self
    }

    fn write(&self, at: &str, text: &str) {
        let path = self.base.join(at);
        std::fs::write(&path, text).unwrap();
        let tree = super::create_parser().parse(text, None).unwrap();
        let mut fa = crate::build::builder::build(&tree, text.as_bytes());
        fa.set_origin(Some(&path));
        self.idx.register_workspace_module(path, Arc::new(fa));
        self.idx.wait_idle();
    }

    fn held(&self, at: &str) -> Arc<CachedModule> {
        self.idx.cached_by_path(&CanonicalPath::resolve(self.base.join(at))).expect("held")
    }

    fn read_with(&self, at: &str) -> Vec<(String, String)> {
        let row = |r: &PrototypeRow| (r.name.clone(), r.prototype.clone());
        self.held(at).analysis.prototypes.read_with.iter().map(row).collect()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn rows(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter().map(|(n, p)| (n.to_string(), p.to_string())).collect()
}

const LIB: &str = "package Lib;\nuse Exporter 'import';\nour @EXPORT = qw(once);\nsub once(&;$) { $_[0]->() }\n1;\n";
const APP: &str = "package App;\nuse Lib;\nmy $c;\nonce { $c = App->new } 'made';\n$c->go;\nsub new { bless {}, shift }\nsub go { 1 }\n1;\n";

#[test]
fn a_project_file_is_read_with_its_modules_prototypes() {
    let p = Project::new("project", &[("proj/Lib.pm", LIB), ("proj/App.pm", APP)]).walked();
    assert_eq!(p.read_with("proj/App.pm"), rows(&[("once", "&;$")]));
    let app = p.idx.bag_present(&p.held("proj/App.pm"));
    let c = app.inferred_type_via_bag("$c", Point::new(4, 0));
    // The block may never run: it is a sub given to `once`.
    assert_eq!(c.as_ref().map(format_type_shape).as_deref(), Some("Maybe<App>"));
}

#[test]
fn an_installed_modules_landing_reads_the_files_that_call_it_again() {
    use crate::build::dependency_map::Ask;
    let installed = "package Installed;\nuse Lib;\nonce { 1 } 'x';\n1;\n";
    let p = Project::new("landing", &[("inc/Lib.pm", LIB), ("inc/Installed.pm", installed), ("proj/App.pm", APP)]).walked();
    assert_eq!(p.read_with("proj/App.pm"), rows(&[]), "nothing has asked for Lib");
    p.idx.request(Ask::Name("Installed".into()));
    p.idx.wait_idle();
    assert_eq!(p.read_with("proj/App.pm"), rows(&[("once", "&;$")]));
    assert_eq!(p.read_with("inc/Installed.pm"), rows(&[("once", "&;$")]), "a dependency too");
}

#[test]
fn a_changed_or_removed_prototype_reads_its_callers_again() {
    let p = Project::new("changed", &[("proj/Lib.pm", LIB), ("proj/App.pm", APP)]).walked();
    p.write("proj/Lib.pm", &LIB.replace("(&;$)", "(&@)"));
    assert_eq!(p.read_with("proj/App.pm"), rows(&[("once", "&@")]));
    p.write("proj/Lib.pm", &LIB.replace("(&;$)", ""));
    assert_eq!(p.read_with("proj/App.pm"), rows(&[]));
    p.write("proj/Lib.pm", LIB);
    assert_eq!(p.read_with("proj/App.pm"), rows(&[("once", "&;$")]));
    std::fs::remove_file(p.base.join("proj/Lib.pm")).unwrap();
    p.idx.unregister_workspace_path(&p.base.join("proj/Lib.pm"));
    p.idx.wait_idle();
    assert_eq!(p.read_with("proj/App.pm"), rows(&[]));
}

/// An export list names the sub a call means, so a change of the list alone
/// is enough.
#[test]
fn a_module_that_stops_exporting_the_sub_takes_its_prototype_along() {
    let p = Project::new("exports", &[("proj/Lib.pm", LIB), ("proj/App.pm", APP)]).walked();
    p.write("proj/Lib.pm", &LIB.replace("qw(once)", "qw()"));
    assert_eq!(p.read_with("proj/App.pm"), rows(&[]));
}

#[test]
fn the_later_use_of_a_name_decides() {
    let other = LIB.replace("package Lib;", "package Other;").replace("(&;$)", "($)");
    let app = "package App;\nuse Lib;\nuse Other;\nmy @a = (once $x, 2);\nonce { 1 } 2;\n1;\n";
    let p = Project::new("later", &[("proj/Lib.pm", LIB), ("proj/Other.pm", &other), ("proj/App.pm", app)]).walked();
    assert_eq!(p.read_with("proj/App.pm"), rows(&[("once", "$")]));
}

/// The row keeps what the file was read with, so the next start holds that
/// reading and owes none. Stepped here: the store is this thread's.
#[test]
fn a_stored_reading_is_the_one_a_warm_start_holds() {
    let p = Project::new("warm", &[("proj/Lib.pm", LIB), ("proj/App.pm", APP)]);
    let cache = p.base.join("cache");
    super::module_cache::with_test_cache_dir(&cache, std::time::Duration::from_secs(5), || {
        let start = || {
            let core = Arc::new(IndexCore::new());
            let idx = ModuleIndex::from_core(Arc::clone(&core));
            super::index_workspace_with_index(&p.base.join("proj"), &idx, None, None);
            let conn = super::module_cache::open_cache_db(None, "perl").expect("a store");
            let replaced = super::reread::Rereader::new(core).step(Some(&conn));
            let app = idx.cached_by_path(&CanonicalPath::resolve(p.base.join("proj/App.pm"))).expect("held");
            assert!(app.analysis.bag_is_evicted(), "its row can bring the bag back");
            (replaced, app.analysis.prototypes.read_with.clone())
        };
        let read_with = vec![PrototypeRow { package: "App".into(), name: "once".into(), prototype: "&;$".into() }];
        assert_eq!(start(), (1, read_with.clone()));
        assert_eq!(start(), (0, read_with));
    });
}
