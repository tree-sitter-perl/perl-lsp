//! A key read off the value another key holds (`$n->{next}{next}{job}`)
//! is a key of what that value carries, in every projection: a hash that
//! holds itself (a sub that returns its own call, a list a loop builds), a
//! nested literal, a value another file's sub returns.

use super::*;
use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::HashKeyOwner;
use std::path::Path;
use std::sync::Arc;

const QUEUE: &str = "package Queue;\n\
sub new { bless {}, shift }\n\
sub node { my $self = shift; return { job => 'x', next => $self->node } }\n\
sub third { my $self = shift; my $n = $self->node; return $n->{next}{next}{job} }\n\
sub first { my $self = shift; my $n = $self->node; return $n->{job} }\n\
sub chain { my $self = shift; my $n; for my $j (1 .. 3) { $n = { job => $j, next => $n } } return $n }\n\
sub last_job { my $self = shift; my $l = $self->chain; return $l->{next}{next}{job} }\n\
sub conf { return { name => 'q', limits => { depth => 2, burst => { size => 3 } } } }\n\
sub burst { my $c = conf(); return $c->{limits}{burst}{size} }\n\
sub local_walk { my $n = { job => 0, next => undef }; for my $j (1 .. 3) { $n = { job => $j, next => $n } } return $n->{next}{next}{job} + $n->{job} }\n\
1;\n";

const WORKER: &str = "package Worker;\nuse Queue;\n\
sub run { my $q = Queue->new; my $n = $q->node; return $n->{next}{next}{job} }\n1;\n";

struct Fixture {
    store: OpenDocs,
    idx: ModuleIndex,
    queue: PathBuf,
    worker: PathBuf,
}

fn fixture() -> Fixture {
    let store = OpenDocs::new();
    let idx = ModuleIndex::new_for_test();
    let (queue, worker) = (PathBuf::from("/tmp/hk_queue.pm"), PathBuf::from("/tmp/hk_worker.pm"));
    for (p, src) in [(&queue, QUEUE), (&worker, WORKER)] {
        idx.register_workspace_module(p.clone(), Arc::new(parse(src)));
        idx.insert_workspace_for_test(p.clone(), parse(src));
    }
    Fixture { store, idx, queue, worker }
}

/// The set at the `nth` (from 0) `token` on `row` of `src`, a file at `path`.
fn at<'a>(f: &'a Fixture, fa: &'a FileAnalysis, path: &Path, src: &str, row: usize, token: &str, nth: usize) -> CandidateSet<'a> {
    let line = src.lines().nth(row).unwrap();
    let column = line.match_indices(token).nth(nth).unwrap_or_else(|| panic!("no `{token}` #{nth} on row {row}")).0;
    resolve(
        &f.store,
        fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.to_path_buf())),
        tree_sitter::Point { row, column },
        Some(&f.idx),
        OverrideScope::default(),
    )
}

fn col(src: &str, row: usize, token: &str, nth: usize) -> usize {
    src.lines().nth(row).unwrap().match_indices(token).nth(nth).unwrap().0
}

fn sites(locs: &[RefLocation], path: &Path) -> Vec<(usize, usize)> {
    let path = crate::util::canonical_path::CanonicalPath::resolve(path);
    let mut out: Vec<(usize, usize)> = locs
        .iter()
        .filter(|l| matches!(&l.key, FileKey::Path(p) if *p == path))
        .map(|l| (l.span.start.row, l.span.start.column))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn goto_def_through_a_hash_that_holds_itself() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    let (job, next) = ((2, col(QUEUE, 2, "job", 0)), (2, col(QUEUE, 2, "next", 0)));
    // `$n->{next}{next}{job}`: each `next`, then `job`, three drills deep.
    for (token, nth, want) in [("next", 0, next), ("next", 1, next), ("job", 0, job)] {
        let defs = at(&f, &fa, &f.queue, QUEUE, 3, token, nth).definitions();
        assert_eq!(sites(&defs, &f.queue), vec![want], "`{token}` #{nth}: {defs:?}");
    }
}

#[test]
fn goto_def_through_a_list_a_loop_builds() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    let (job, next) = ((5, col(QUEUE, 5, "job", 0)), (5, col(QUEUE, 5, "next", 0)));
    for (token, nth, want) in [("next", 0, next), ("next", 1, next), ("job", 1, job)] {
        let defs = at(&f, &fa, &f.queue, QUEUE, 6, token, nth).definitions();
        assert_eq!(sites(&defs, &f.queue), vec![want], "`{token}` #{nth}: {defs:?}");
    }
}

#[test]
fn goto_def_through_a_nested_literal() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    for token in ["limits", "burst", "size"] {
        // Row 8 spells `burst` in the sub's own name first.
        let nth = usize::from(token == "burst");
        let defs = at(&f, &fa, &f.queue, QUEUE, 8, token, nth).definitions();
        assert_eq!(sites(&defs, &f.queue), vec![(7, col(QUEUE, 7, token, 0))], "`{token}`: {defs:?}");
    }
}

#[test]
fn goto_def_reaches_the_file_that_returns_the_hash() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.worker).unwrap();
    let defs = at(&f, &fa, &f.worker, WORKER, 2, "job", 0).definitions();
    assert_eq!(sites(&defs, &f.queue), vec![(2, col(QUEUE, 2, "job", 0))], "{defs:?}");
}

#[test]
fn references_reach_every_drill() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    // From the declaration and from the deepest read alike.
    for (row, nth) in [(2, 0), (3, 0)] {
        let refs = at(&f, &fa, &f.queue, QUEUE, row, "job", nth).references();
        assert_eq!(
            sites(&refs, &f.queue),
            vec![(2, col(QUEUE, 2, "job", 0)), (3, col(QUEUE, 3, "job", 0)), (4, col(QUEUE, 4, "job", 0))],
            "from row {row}: {refs:?}"
        );
        assert_eq!(sites(&refs, &f.worker), vec![(2, col(WORKER, 2, "job", 0))], "from row {row}: {refs:?}");
    }
    let next = at(&f, &fa, &f.queue, QUEUE, 3, "next", 1).references();
    assert_eq!(
        sites(&next, &f.queue),
        vec![(2, col(QUEUE, 2, "next", 0)), (3, col(QUEUE, 3, "next", 0)), (3, col(QUEUE, 3, "next", 1))],
        "{next:?}"
    );
}

#[test]
fn references_reach_every_drill_of_a_loop_built_list() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    // The sub that returns the list, read by a caller.
    let refs = at(&f, &fa, &f.queue, QUEUE, 6, "job", 1).references();
    assert_eq!(sites(&refs, &f.queue), vec![(5, col(QUEUE, 5, "job", 0)), (6, col(QUEUE, 6, "job", 1))], "{refs:?}");
    // The list walked where it is built: both literals' `job`, both reads.
    let local = at(&f, &fa, &f.queue, QUEUE, 9, "job", 2).references();
    let all: Vec<(usize, usize)> = (0..4).map(|nth| (9, col(QUEUE, 9, "job", nth))).collect();
    assert_eq!(sites(&local, &f.queue), all, "{local:?}");
}

#[test]
fn highlights_and_rename_follow_the_same_drills() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.queue).unwrap();
    let set = at(&f, &fa, &f.queue, QUEUE, 3, "job", 0);
    let wanted = vec![(2, col(QUEUE, 2, "job", 0)), (3, col(QUEUE, 3, "job", 0)), (4, col(QUEUE, 4, "job", 0))];
    assert_eq!(sites(&set.highlights(), &f.queue), wanted);
    let edits: Vec<RefLocation> = set.rename_edits("task").expect("renames").into_iter().map(|(loc, _)| loc).collect();
    assert_eq!(sites(&edits, &f.queue), wanted, "{edits:?}");
    assert_eq!(sites(&edits, &f.worker), vec![(2, col(WORKER, 2, "job", 0))], "{edits:?}");
}

#[test]
fn a_held_value_is_followed_through_a_ternary() {
    // The list ends: `next` holds another entry or nothing.
    let src = "package B;\nsub new { bless {}, shift }\n\
        sub entries { my ($self, @o) = @_; my $order = shift @o; return { order => $order, next => @o ? $self->entries(@o) : undef } }\n\
        sub third { my $self = shift; my $e = $self->entries(1, 2, 3); return $e->{next}{next}{order} }\n1;\n";
    let fa = parse(src);
    let read = fa.refs().iter().rfind(|r| r.target_name == "order").unwrap();
    assert_eq!(read.span.start.row, 3);
    assert_eq!(
        fa.key_owner(read, None),
        Some(HashKeyOwner::Sub { package: Some("B".into()), name: "entries".into() })
    );
}

#[test]
fn a_value_written_through_its_own_key_names_no_owner() {
    // `next` holds only what `next` already held: the question ends, and
    // the first drill still answers.
    let src = "package L;\nsub walk { my $n = { job => 1, next => undef }; $n->{next} = $n->{next}{next}; return $n->{next}{job} }\n1;\n";
    let fa = parse(src);
    let read = fa.refs().iter().rfind(|r| r.target_name == "job").unwrap();
    assert_eq!(fa.key_owner(read, None), None);
    let first = fa.refs().iter().rfind(|r| r.target_name == "next").unwrap();
    assert!(matches!(fa.key_owner(first, None), Some(HashKeyOwner::Variable { .. })));
}
