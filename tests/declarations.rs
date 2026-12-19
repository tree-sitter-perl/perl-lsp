//! Bodiless declarations across files (`sub NAME;`): a bodied definition in
//! any file is what a verb lands on; a declaration answers only for a name
//! nothing defines — the XS subs Camelcade's `_Deparsed_XSubs.pm` lists.
//!
//! Each verb runs twice against one cache: cold, then warm, where the
//! workspace copies are stripped and workspace/symbol answers from rows.

use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_perl-lsp");

const XSUBS: &str = "package\nList::Util {\nsub first(&@) ;\nsub sum(@) ;\n}\n";
// The declaration sorts first in one package and last in the other, so
// neither answer can come from file order.
const A: &str = "package Q;\nsub foo;\nsub bar { 1 }\n1;\n";
const Z: &str = "package Q;\nsub foo { 1 }\nsub new { bless {}, shift }\n1;\n";
const B: &str = "package R;\nsub baz { 1 }\n1;\n";
const Y: &str = "package R;\nsub baz;\n1;\n";
const SCRIPT: &str = "use strict;\nQ::foo();\nmy $q = Q->new;\n$q->foo;\nR::baz();\nList::Util::first(sub { 1 }, 1, 2);\nList::Util::sum(1, 2);\n";

fn fixture(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("perl-lsp-declarations-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("_Deparsed_XSubs.pm"), XSUBS).unwrap();
    for (name, src) in [("A", A), ("Z", Z), ("B", B), ("Y", Y)] {
        std::fs::write(dir.join("lib").join(format!("{name}.pm")), src).unwrap();
    }
    std::fs::write(dir.join("script.pl"), SCRIPT).unwrap();
    dir
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join(".test-cache"))
        .output()
        .expect("run perl-lsp");
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// `file:line` of a positional `--definition` in `script.pl`, the file
/// relative to `dir`.
fn definition(dir: &Path, line: u32, col: u32) -> String {
    definition_in(dir, "script.pl", line, col)
}

/// `file:line` of the first `--definition` landing from `file`.
fn definition_in(dir: &Path, file: &str, line: u32, col: u32) -> String {
    let out = run(dir, &["--definition", ".", file, &line.to_string(), &col.to_string()]);
    let first = out.lines().next().unwrap_or_default();
    let rel = first.strip_prefix(&format!("{}/", dir.display())).unwrap_or(first);
    rel.rsplit_once(':').map_or(rel, |(head, _col)| head).to_string()
}

/// `(file, line)` of each workspace/symbol hit, the file relative to `dir`.
fn workspace_symbol(dir: &Path, query: &str) -> Vec<(String, u64)> {
    let out = run(dir, &["--workspace-symbol", ".", query]);
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    let mut hits: Vec<(String, u64)> = parsed
        .as_array()
        .expect("array")
        .iter()
        .filter(|h| h["name"] == query)
        .map(|h| {
            let file = h["file"].as_str().unwrap();
            let rel = file.strip_prefix(&format!("{}/", dir.display())).unwrap_or(file);
            (rel.to_string(), h["line"].as_u64().unwrap())
        })
        .collect();
    hits.sort();
    hits
}

#[test]
fn a_bodied_definition_anywhere_beats_a_declaration() {
    let dir = fixture("bodied");
    for pass in ["cold", "warm"] {
        assert_eq!(definition(&dir, 1, 3), "lib/Z.pm:1", "{pass}: Q::foo()");
        assert_eq!(definition(&dir, 3, 4), "lib/Z.pm:1", "{pass}: $q->foo");
        assert_eq!(definition(&dir, 4, 3), "lib/B.pm:1", "{pass}: R::baz()");
        assert_eq!(definition_in(&dir, "lib/A.pm", 1, 4), "lib/Z.pm:1", "{pass}: from `sub foo;`");
        assert_eq!(definition_in(&dir, "lib/Y.pm", 1, 4), "lib/B.pm:1", "{pass}: from `sub baz;`");
        assert_eq!(workspace_symbol(&dir, "foo"), vec![("lib/Z.pm".to_string(), 1)], "{pass}");
        assert_eq!(workspace_symbol(&dir, "baz"), vec![("lib/B.pm".to_string(), 1)], "{pass}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_declaration_answers_for_a_name_nothing_defines() {
    let dir = fixture("declared");
    for pass in ["cold", "warm"] {
        assert_eq!(definition(&dir, 5, 12), "_Deparsed_XSubs.pm:2", "{pass}: List::Util::first");
        assert_eq!(workspace_symbol(&dir, "first"), vec![("_Deparsed_XSubs.pm".to_string(), 2)], "{pass}");
        let sig = run(&dir, &["--signature-help", ".", "script.pl", "6", "19"]);
        assert!(sig.contains("sum(@)"), "{pass}: {sig}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
