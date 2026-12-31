use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The text of every file under `dir` (or of the one file it is).
fn texts(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            texts(&entry.expect("dir entry").path(), out);
        }
    } else if let Ok(text) = std::fs::read_to_string(dir) {
        out.push((dir.to_path_buf(), text));
    }
}

/// Every tag marked where a limit's rule may stand: the sources, the query
/// documents, the plugins, the design notes.
fn marked() -> BTreeMap<String, PathBuf> {
    let mut files = Vec::new();
    for dir in ["src", "queries", "frameworks", "docs"] {
        texts(&root().join(dir), &mut files);
    }
    let mut out = BTreeMap::new();
    for (path, text) in files {
        // The table's own files name every limit.
        if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("limits")) {
            continue;
        }
        for rest in text.split("TODO(").skip(1) {
            let Some((tag, _)) = rest.split_once(')') else { continue };
            if tag.starts_with(|c: char| c.is_ascii_lowercase()) && tag.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
                out.entry(tag.to_string()).or_insert_with(|| path.clone());
            }
        }
        for rest in text.split("Limit::").skip(1) {
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
            if let Some(row) = ALL.iter().find(|r| format!("{:?}", r.limit) == name) {
                out.entry(row.tag.to_string()).or_insert_with(|| path.clone());
            }
        }
    }
    out
}

#[test]
fn every_marked_limit_has_a_row_and_every_row_a_mark() {
    let marked = marked();
    let rows: BTreeSet<&str> = ALL.iter().map(|r| r.tag).collect();
    assert_eq!(rows.len(), ALL.len(), "a tag has two rows");
    let unlisted: Vec<_> = marked.iter().filter(|(tag, _)| !rows.contains(tag.as_str())).collect();
    assert!(unlisted.is_empty(), "limits with no row in src/model/limits.rs, which says what each loses and by what example: {unlisted:?}");
    let closed: Vec<_> = rows.iter().filter(|tag| !marked.contains_key(**tag)).collect();
    assert!(closed.is_empty(), "rows nothing in the code or the design notes marks any more; drop them: {closed:?}");
}

/// An example is a known failure in gold. Once it passes gold says so, its row
/// there is promoted, and this asks for the limit's row to go.
#[test]
fn every_example_is_a_known_failure_in_gold() {
    let mut files = Vec::new();
    texts(&root().join("gold-corpus/fixtures"), &mut files);
    let mut known_failures = BTreeSet::new();
    for (path, text) in &files {
        let json: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for row in json["rows"].as_array().into_iter().flatten() {
            if row["status"] == "xfail" {
                known_failures.extend(row["id"].as_str().map(str::to_string));
            }
        }
    }
    let missing: Vec<_> = ALL
        .iter()
        .filter_map(|r| match r.seen {
            Seen::Loses { example: Example::Gold(id), .. } if !known_failures.contains(id) => Some((r.tag, id)),
            _ => None,
        })
        .collect();
    assert!(missing.is_empty(), "no xfail row in gold-corpus/fixtures: {missing:?}");
}

/// What shipped before the table stands without an answer, and nothing joins
/// it: a new limit says what it loses, and Veesh answers. Lower these when a
/// row is looked at or closed; never raise them.
#[test]
fn what_shipped_unanswered_only_shrinks() {
    let count = |of: fn(&Seen) -> bool| ALL.iter().filter(|r| of(&r.seen)).count();
    assert_eq!(count(|s| matches!(s, Seen::ShippedUnread)), 112);
    assert_eq!(count(|s| matches!(s, Seen::Loses { veesh: Veesh::ShippedFirst, .. })), 4);
}
