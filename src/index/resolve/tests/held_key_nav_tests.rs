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
    // What `entries` returns answers first; each level under `next` is a
    // group of its own after it.
    let entries = HashKeyOwner::Sub { package: Some("B".into()), name: "entries".into() };
    let owners = fa.key_owner(read, None);
    assert_eq!(owners.iter().next(), Some(&entries), "{owners:?}");
    assert!(owners.contains(&entries.held("next").held("next")), "{owners:?}");
}

#[test]
fn a_value_written_through_its_own_key_names_no_owner() {
    // `next` holds only what `next` already held: the question ends with
    // no value's owner, leaving the level's own group, and the first drill
    // still answers.
    let src = "package L;\nsub walk { my $n = { job => 1, next => undef }; $n->{next} = $n->{next}{next}; return $n->{next}{job} }\n1;\n";
    let fa = parse(src);
    let read = fa.refs().iter().rfind(|r| r.target_name == "job").unwrap();
    assert!(
        matches!(fa.key_owner(read, None).single(), Some(HashKeyOwner::Held { holder, key }) if matches!(**holder, HashKeyOwner::Variable { .. }) && &**key == "next")
    );
    let first = fa.refs().iter().rfind(|r| r.target_name == "next").unwrap();
    assert!(matches!(fa.key_owner(first, None).single(), Some(HashKeyOwner::Variable { .. })));
}

// ---- A value several holders hold: the key's owners are a set ----

/// Index `files` as workspace modules.
fn indexed(files: &[(&str, &str)]) -> (OpenDocs, ModuleIndex) {
    let idx = ModuleIndex::new_for_test();
    for (p, src) in files {
        idx.register_workspace_module(PathBuf::from(p), Arc::new(parse(src)));
        idx.insert_workspace_for_test(PathBuf::from(p), parse(src));
    }
    (OpenDocs::new(), idx)
}

/// The set at the `nth` `token` on `row` of the file at `path`.
fn set_at<'a>(
    store: &'a OpenDocs,
    idx: &'a ModuleIndex,
    fa: &'a FileAnalysis,
    path: &str,
    src: &str,
    row: usize,
    token: &str,
    nth: usize,
) -> CandidateSet<'a> {
    resolve(
        store,
        fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(PathBuf::from(path))),
        tree_sitter::Point { row, column: col(src, row, token, nth) },
        Some(idx),
        OverrideScope::default(),
    )
}

/// The read of `key` off the variable `var`.
fn read_on<'a>(fa: &'a FileAnalysis, key: &str, var: &str) -> &'a crate::model::file_analysis::Ref {
    fa.refs()
        .iter()
        .find(|r| r.target_name == key && matches!(&r.kind, RefKind::HashKeyAccess { var_text, .. } if var_text == var))
        .unwrap_or_else(|| panic!("no read of {key} off {var}"))
}

fn renamed(set: &CandidateSet<'_>, to: &str, path: &str) -> Vec<(usize, usize)> {
    let edits: Vec<RefLocation> = set.rename_edits(to).expect("renames").into_iter().map(|(l, _)| l).collect();
    sites(&edits, Path::new(path))
}

const CONF: &str = "package Conf;\n\
sub get_config { return { host => 'h', port => 1 } }\n\
sub wrap { my $c = get_config(); print $c->{host}; $c->{extra} = 1; return $c }\n\
sub wrap2 { my $d = wrap(); print $d->{host}; return $d }\n\
sub user { my $w = wrap(); print $w->{host}, $w->{extra}; my $v = wrap2(); print $v->{port} }\n\
sub alias { my $a = get_config(); my $b = $a; print $b->{port} }\n\
sub with_defaults { my ($o) = @_; $o->{depth} //= 2; return $o }\n\
sub defaults_user { my $r = with_defaults({ depth => 1 }); print $r->{depth} }\n\
sub spin { my ($a, $b) = ({ k => 1 }, { k => 2 }); for my $i (1 .. 3) { $a = $b; $b = $a } return $a->{k} }\n\
1;\n";

const CLIENT: &str = "package Client;\nuse Conf;\n\
sub run { my $w = Conf::wrap(); print $w->{host}; return $w->{extra} }\n1;\n";

const CONF_PM: &str = "/tmp/hko_conf.pm";
const CLIENT_PM: &str = "/tmp/hko_client.pm";

fn conf() -> (OpenDocs, ModuleIndex) {
    indexed(&[(CONF_PM, CONF), (CLIENT_PM, CLIENT)])
}

#[test]
fn a_wrapper_reads_its_producers_keys() {
    let (store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let host = (1, col(CONF, 1, "host", 0));
    let wrap_host = (2, col(CONF, 2, "host", 0));
    // The wrapper's own read and its caller's land on the producer's
    // literal first; the wrapper declares `host` too.
    for (row, nth) in [(2, 0), (4, 0)] {
        let defs = set_at(&store, &idx, &fa, CONF_PM, CONF, row, "host", nth).definitions();
        let got = sites(&defs, Path::new(CONF_PM));
        assert!(got.contains(&host), "row {row}: {defs:?}");
        assert_eq!(defs.first().map(|l| (l.span.start.row, l.span.start.column)), Some(host), "producer first, row {row}: {defs:?}");
        if row == 4 {
            assert!(got.contains(&wrap_host), "the wrapper declares it too: {defs:?}");
        }
    }
    // References and rename from the producer and from the caller alike.
    let all = vec![host, wrap_host, (3, col(CONF, 3, "host", 0)), (4, col(CONF, 4, "host", 0))];
    for (row, nth) in [(1, 0), (4, 0)] {
        let set = set_at(&store, &idx, &fa, CONF_PM, CONF, row, "host", nth);
        assert_eq!(sites(&set.references(), Path::new(CONF_PM)), all, "references from row {row}");
        assert_eq!(sites(&set.references(), Path::new(CLIENT_PM)), vec![(2, col(CLIENT, 2, "host", 0))], "references from row {row}");
        assert_eq!(renamed(&set, "server", CONF_PM), all, "rename from row {row}");
        assert_eq!(renamed(&set, "server", CLIENT_PM), vec![(2, col(CLIENT, 2, "host", 0))], "rename from row {row}");
    }
    // From the caller in the other file.
    let client = idx.workspace_file_for_test(Path::new(CLIENT_PM)).unwrap();
    let set = set_at(&store, &idx, &client, CLIENT_PM, CLIENT, 2, "host", 0);
    assert_eq!(sites(&set.definitions(), Path::new(CONF_PM)).first(), Some(&host));
    assert_eq!(sites(&set.references(), Path::new(CONF_PM)), all);
    assert_eq!(renamed(&set, "server", CONF_PM), all);
}

#[test]
fn a_key_only_the_wrapper_writes_is_the_wrappers() {
    let (store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let extra = (2, col(CONF, 2, "extra", 0));
    let defs = set_at(&store, &idx, &fa, CONF_PM, CONF, 4, "extra", 0).definitions();
    assert_eq!(sites(&defs, Path::new(CONF_PM)), vec![extra], "{defs:?}");
    let client = idx.workspace_file_for_test(Path::new(CLIENT_PM)).unwrap();
    let set = set_at(&store, &idx, &client, CLIENT_PM, CLIENT, 2, "extra", 0);
    assert_eq!(sites(&set.definitions(), Path::new(CONF_PM)), vec![extra]);
    let want = vec![extra, (4, col(CONF, 4, "extra", 0))];
    assert_eq!(sites(&set.references(), Path::new(CONF_PM)), want);
    assert_eq!(renamed(&set, "more", CONF_PM), want);
    let from_wrap = set_at(&store, &idx, &fa, CONF_PM, CONF, 2, "extra", 0);
    assert_eq!(sites(&from_wrap.references(), Path::new(CLIENT_PM)), vec![(2, col(CLIENT, 2, "extra", 0))]);
    assert_eq!(renamed(&from_wrap, "more", CONF_PM), want);
}

#[test]
fn a_wrapper_of_a_wrapper_keeps_its_owners_in_order() {
    let (_store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let port = fa.refs().iter().find(|r| r.target_name == "port" && r.span.start.row == 4).unwrap();
    let owners: Vec<String> = fa.key_owner(port, Some(&idx)).iter().map(|o| o.display_name()).collect();
    assert_eq!(&owners[..3], ["get_config", "wrap", "wrap2"], "{owners:?}");
    let (store, _) = (OpenDocs::new(), ());
    let set = set_at(&store, &idx, &fa, CONF_PM, CONF, 4, "port", 0);
    assert_eq!(sites(&set.definitions(), Path::new(CONF_PM)), vec![(1, col(CONF, 1, "port", 0))]);
    let all = vec![(1, col(CONF, 1, "port", 0)), (4, col(CONF, 4, "port", 0)), (5, col(CONF, 5, "port", 0))];
    assert_eq!(sites(&set.references(), Path::new(CONF_PM)), all);
    let from_producer = set_at(&store, &idx, &fa, CONF_PM, CONF, 1, "port", 0);
    assert_eq!(renamed(&from_producer, "p", CONF_PM), all);
    assert_eq!(renamed(&set, "p", CONF_PM), all);
}

#[test]
fn an_alias_reads_what_it_was_given() {
    let (store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let set = set_at(&store, &idx, &fa, CONF_PM, CONF, 5, "port", 0);
    assert_eq!(sites(&set.definitions(), Path::new(CONF_PM)), vec![(1, col(CONF, 1, "port", 0))]);
    assert!(sites(&set.references(), Path::new(CONF_PM)).contains(&(1, col(CONF, 1, "port", 0))));
    let from_producer = set_at(&store, &idx, &fa, CONF_PM, CONF, 1, "port", 0);
    assert!(renamed(&from_producer, "p", CONF_PM).contains(&(5, col(CONF, 5, "port", 0))));
}

#[test]
fn a_returned_parameter_is_its_input_and_its_result() {
    let (store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    // The argument key, the parameter's key and the caller's read: one group.
    let all = vec![(6, col(CONF, 6, "depth", 0)), (7, col(CONF, 7, "depth", 0)), (7, col(CONF, 7, "depth", 1))];
    for (row, nth) in [(6, 0), (7, 0), (7, 1)] {
        let set = set_at(&store, &idx, &fa, CONF_PM, CONF, row, "depth", nth);
        assert_eq!(sites(&set.references(), Path::new(CONF_PM)), all, "from {row}/{nth}");
        assert_eq!(renamed(&set, "level", CONF_PM), all, "from {row}/{nth}");
        assert_eq!(sites(&set.definitions(), Path::new(CONF_PM)), vec![(6, col(CONF, 6, "depth", 0))], "from {row}/{nth}");
    }
    let owners = fa.key_owner(read_on(&fa, "depth", "$r"), Some(&idx));
    assert!(matches!(owners.iter().next(), Some(HashKeyOwner::Input { .. })), "input first: {owners:?}");
    assert!(owners.any(|o| matches!(o, HashKeyOwner::Sub { name, .. } if name == "with_defaults")), "{owners:?}");
}

#[test]
fn variables_written_from_each_other_in_a_loop_end() {
    let (store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let read = fa.refs().iter().rfind(|r| r.target_name == "k").unwrap();
    assert!(!fa.key_owner(read, Some(&idx)).is_empty());
    let _ = set_at(&store, &idx, &fa, CONF_PM, CONF, 8, "k", 2).references();
}

#[test]
fn a_class_instance_answers_its_class_alone() {
    let src = "package Pt;\nsub new { my ($c, %a) = @_; bless { x => $a{x} }, $c }\n\
               package main;\nsub get { my $p = Pt->new(x => 1); return $p }\nmy $q = get(); print $q->{x};\n";
    let fa = parse(src);
    assert_eq!(fa.key_owner(read_on(&fa, "x", "$q"), None).single(), Some(&HashKeyOwner::Class("Pt".into())));
}

#[test]
fn completion_on_a_wrappers_value_offers_every_owners_keys() {
    let (_store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let labels: Vec<String> = fa
        .complete_hash_keys_for_sub("wrap", tree_sitter::Point { row: 4, column: 0 }, Some(&idx))
        .into_iter()
        .map(|c| c.label)
        .collect();
    for k in ["host", "port", "extra"] {
        assert!(labels.iter().any(|l| l == k), "{k}: {labels:?}");
    }
}

#[test]
fn a_sub_returning_its_own_literal_answers_without_its_bag() {
    let whole = parse(CONF);
    let sub = |fa: &FileAnalysis, name: &str| fa.symbols().iter().find(|s| s.name == name && matches!(s.kind, crate::model::file_analysis::SymKind::Sub)).unwrap().id;
    let own = |fa: &FileAnalysis, name: &str| matches!(fa.symbol(sub(fa, name)).detail, crate::model::file_analysis::SymbolDetail::Sub { returns_own_keys: true, .. });
    assert!(own(&whole, "get_config"));
    assert!(!own(&whole, "wrap"), "a wrapper's keys are another sub's too");
    let walked = whole.walked_returned_keys_owner(sub(&whole, "get_config"));
    assert_eq!(walked.single(), Some(&HashKeyOwner::Sub { package: Some("Conf".into()), name: "get_config".into() }));
    let mut stripped = parse(CONF);
    stripped.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    assert_eq!(stripped.sub_returned_keys_owner(sub(&stripped, "get_config"), None), walked);
}

const FORK: &str = "package Fork;\n\
sub build { return { job => 'a', bler => 1 } }\n\
sub other { return { job => 'c', sner => 2 } }\n\
sub both { my $x = shift; my $t = $x ? build() : other(); print $t->{job}, $t->{bler} }\n\
sub pick { my $x = shift; return $x ? build() : other() }\n\
sub picked { print pick(1)->{job} }\n\
1;\n";
const FORK_PM: &str = "/tmp/hko_fork.pm";

#[test]
fn goto_def_offers_every_owner_that_declares_the_key() {
    let (store, idx) = indexed(&[(FORK_PM, FORK)]);
    let fa = idx.workspace_file_for_test(Path::new(FORK_PM)).unwrap();
    let defs = set_at(&store, &idx, &fa, FORK_PM, FORK, 3, "job", 0).definitions();
    let got: Vec<(usize, usize)> = defs.iter().map(|l| (l.span.start.row, l.span.start.column)).collect();
    assert_eq!(got, vec![(1, col(FORK, 1, "job", 0)), (2, col(FORK, 2, "job", 0))], "in owner order: {defs:?}");
}

#[test]
fn rename_from_one_producer_refuses_a_value_another_produces_too() {
    let (store, idx) = indexed(&[(FORK_PM, FORK)]);
    let fa = idx.workspace_file_for_test(Path::new(FORK_PM)).unwrap();
    let picked = fa.refs().iter().find(|r| r.target_name == "job" && r.span.start.row == 5).unwrap();
    let owners: Vec<String> = fa.key_owner(picked, Some(&idx)).iter().map(|o| o.display_name()).collect();
    assert_eq!(owners, ["build", "other", "pick"], "{picked:?}");
    let set = set_at(&store, &idx, &fa, FORK_PM, FORK, 1, "job", 0);
    // References still show every site the value reaches.
    let refs = sites(&set.references(), Path::new(FORK_PM));
    assert!(refs.contains(&(3, col(FORK, 3, "job", 0))) && refs.contains(&(5, col(FORK, 5, "job", 0))), "{refs:?}");
    let err = set.rename_edits("task").expect_err("refuses");
    // It names the site the rename would miss: `other`'s own literal.
    assert!(err.contains("other") && err.contains("hko_fork.pm:3 this rename would miss"), "{err}");
    assert!(set.renameable().is_err(), "prepareRename answers the refusal");
    // From a site that holds both, every producer renames together.
    let from_both = set_at(&store, &idx, &fa, FORK_PM, FORK, 5, "job", 0);
    let all = renamed(&from_both, "task", FORK_PM);
    for want in [(1, col(FORK, 1, "job", 0)), (2, col(FORK, 2, "job", 0)), (3, col(FORK, 3, "job", 0)), (5, col(FORK, 5, "job", 0))] {
        assert!(all.contains(&want), "{want:?} in {all:?}");
    }
}

#[test]
fn rename_refuses_a_name_an_owner_already_has() {
    let (store, idx) = indexed(&[(FORK_PM, FORK)]);
    let fa = idx.workspace_file_for_test(Path::new(FORK_PM)).unwrap();
    // `$t` holds `build`'s and `other`'s hash; `other`'s has a `sner`.
    let set = set_at(&store, &idx, &fa, FORK_PM, FORK, 3, "bler", 0);
    let err = set.rename_edits("sner").expect_err("refuses");
    assert!(err.contains("sner") && err.contains("other"), "{err}");
    assert!(set.rename_edits("snarl").is_ok());
    assert!(set.renameable().is_ok(), "the probe name is no collision");
}

const QSRC: &str = "package Q;\n\
sub build { my $n = { job => 'a', next => undef }; $n = { job => 'b', next => $n }; return $n }\n\
sub no_return { my $n = build(); my $second = $n->{next}; print $second->{job} }\n\
sub returns_it { my $n = build(); my $second = $n->{next}; print $second->{job}; return $second }\n\
sub reader { print returns_it()->{job} }\n\
1;\n";
const Q_PM: &str = "/tmp/hko_q.pm";

#[test]
fn a_held_node_read_through_a_lexical_is_its_producers() {
    let (store, idx) = indexed(&[(Q_PM, QSRC)]);
    let fa = idx.workspace_file_for_test(Path::new(Q_PM)).unwrap();
    let literals = [(1, col(QSRC, 1, "job", 0)), (1, col(QSRC, 1, "job", 1))];
    let reads = [(2, col(QSRC, 2, "job", 0)), (3, col(QSRC, 3, "job", 0)), (4, col(QSRC, 4, "job", 0))];
    for (row, nth) in [(2, 0), (3, 0), (4, 0)] {
        let set = set_at(&store, &idx, &fa, Q_PM, QSRC, row, "job", nth);
        let defs = sites(&set.definitions(), Path::new(Q_PM));
        assert!(literals.iter().any(|l| defs.first() == Some(l)), "row {row}: {defs:?}");
        let refs = sites(&set.references(), Path::new(Q_PM));
        for want in literals.iter().chain(&reads) {
            assert!(refs.contains(want), "row {row}: {want:?} in {refs:?}");
        }
        let edits = renamed(&set, "task", Q_PM);
        for want in literals.iter().chain(&reads) {
            assert!(edits.contains(want), "rename row {row}: {want:?} in {edits:?}");
        }
    }
    let from_literal = set_at(&store, &idx, &fa, Q_PM, QSRC, 1, "job", 0);
    let edits = renamed(&from_literal, "task", Q_PM);
    for want in reads {
        assert!(edits.contains(&want), "from the literal: {want:?} in {edits:?}");
    }
}

const BZ: &str = "package Bz;\n\
sub new { bless {}, shift }\n\
sub params { my $self = shift; return $self->{params} }\n\
sub update_params { my ($self, $params) = @_; $params ||= $self->{params}; $self->{params} = $params; return 1 }\n\
1;\n";
const BZ_A: &str = "package BzA;\nuse Bz;\nsub run { print Bz->params->{maintainer} }\n1;\n";
const BZ_B: &str = "package BzB;\nuse Bz;\nsub go { my $m = Bz->params->{maintainer}; return $m }\n1;\n";
const BZ_PM: &str = "/tmp/hko_bz/Bz.pm";
const BZ_A_PM: &str = "/tmp/hko_bz/BzA.pm";
const BZ_B_PM: &str = "/tmp/hko_bz/BzB.pm";

/// A slot also written from a parameter (`$params ||= $self->{params};
/// $self->{params} = $params`) adds a source with no site of the key: the
/// rename leaves nothing of it behind, so every read renames.
#[test]
fn a_source_with_no_site_of_the_key_does_not_block_rename() {
    let (store, idx) = indexed(&[(BZ_PM, BZ), (BZ_A_PM, BZ_A), (BZ_B_PM, BZ_B)]);
    let a = idx.workspace_file_for_test(Path::new(BZ_A_PM)).unwrap();
    let set = set_at(&store, &idx, &a, BZ_A_PM, BZ_A, 2, "maintainer", 0);
    let edits: Vec<RefLocation> = set.rename_edits("zz").expect("renames").into_iter().map(|(l, _)| l).collect();
    assert_eq!(sites(&edits, Path::new(BZ_A_PM)), vec![(2, col(BZ_A, 2, "maintainer", 0))], "{edits:?}");
    assert_eq!(sites(&edits, Path::new(BZ_B_PM)), vec![(2, col(BZ_B, 2, "maintainer", 0))], "{edits:?}");
    let b = idx.workspace_file_for_test(Path::new(BZ_B_PM)).unwrap();
    let from_b = set_at(&store, &idx, &b, BZ_B_PM, BZ_B, 2, "maintainer", 0);
    assert!(from_b.rename_edits("zz").is_ok());
}

const RING_A: &str = "package RingA;\nuse RingB;\n\
sub f { my $x = RingB::g(); $x->{from_f} = 1; return $x }\n\
sub read { my $r = f(); return $r->{from_g} + $r->{from_f} }\n1;\n";
const RING_B: &str = "package RingB;\nuse RingA;\n\
sub g { my $y = RingA::f(); $y->{from_g} = 2; return $y }\n\
sub read { my $s = g(); return $s->{from_f} }\n1;\n";
const RING_A_PM: &str = "/tmp/hko_ring/RingA.pm";
const RING_B_PM: &str = "/tmp/hko_ring/RingB.pm";

/// Every key read's owners in every file, asked one after another as the
/// readers of one request ask them.
fn every_key_owner(idx: &ModuleIndex, paths: &[&str]) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for p in paths {
        let fa = idx.workspace_file_for_test(Path::new(p)).unwrap();
        for r in fa.refs().iter().filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. })) {
            out.push(fa.key_owner(r, Some(idx)).iter().map(|o| format!("{o:?}")).collect());
        }
    }
    out
}

/// A request's answer memo serves a producer's keys to every site that
/// reads them, in its own file or another, and changes no answer: not on the first pass, which fills it,
/// nor on the second, which it answers; not where a cycle through another
/// file cuts a walk, which a remembered answer must not carry elsewhere.
#[test]
fn a_requests_memo_changes_no_key_owner() {
    // The in-file questions (a sub's returns, a value, a slot's writes in
    // the asking file) are asked across every fixture; `QSRC` and `QUEUE`
    // hold values that drill into themselves.
    let fixtures: [&[(&str, &str)]; 5] = [
        &[(CONF_PM, CONF), (CLIENT_PM, CLIENT)],
        &[(Q_PM, QSRC)],
        &[("/tmp/hko_queue.pm", QUEUE), ("/tmp/hko_worker.pm", WORKER)],
        &[(BZ_PM, BZ), (BZ_A_PM, BZ_A), (BZ_B_PM, BZ_B)],
        &[(RING_A_PM, RING_A), (RING_B_PM, RING_B)],
    ];
    for files in fixtures {
        let (_store, idx) = indexed(files);
        let paths: Vec<&str> = files.iter().map(|(p, _)| *p).collect();
        let fresh = crate::model::witnesses::without_fold_memo(|| every_key_owner(&idx, &paths));
        let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
        let _request = crate::model::witnesses::FoldMemoScope::for_request(lookup);
        assert_eq!(every_key_owner(&idx, &paths), fresh, "first pass over {paths:?}");
        assert_eq!(every_key_owner(&idx, &paths), fresh, "remembered pass over {paths:?}");
    }
}

/// An enrichment that pushes no witness still re-stamps and re-indexes the
/// refs, so the analysis' content key moves with them: an in-file answer
/// remembered before it is not served after it, and the answer after it is
/// a fresh walk's.
#[test]
fn an_enrichment_that_pushes_no_witness_moves_the_content_key() {
    let (_store, idx) = conf();
    let fa = idx.workspace_file_for_test(Path::new(CONF_PM)).unwrap();
    let mut copy = (*fa).clone();
    let before = copy.content_generation().expect("a built analysis names its content");
    assert_eq!(before, fa.content_generation().unwrap(), "a clone is the same content");
    let lookup: &dyn crate::model::file_analysis::CrossFileLookup = &idx;
    let _request = crate::model::witnesses::FoldMemoScope::for_request(lookup);
    let owners = |fa: &FileAnalysis| -> Vec<Vec<String>> {
        fa.refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))
            .map(|r| fa.key_owner(r, Some(&idx)).iter().map(|o| format!("{o:?}")).collect())
            .collect()
    };
    let remembered = owners(&copy);
    copy.enrich_imported_types_with_keys(Some(&idx));
    let after = copy.content_generation().unwrap();
    assert_eq!(after.0, before.0, "fixture: the enrichment pushes no witness");
    assert_ne!(after, before, "rebinding refs left the content key where it was");
    let fresh = crate::model::witnesses::without_fold_memo(|| owners(&copy));
    assert_eq!(owners(&copy), fresh, "an answer after the enrichment is a fresh walk's");
    assert_eq!(remembered.len(), fresh.len());
}

// ---- A level a literal holds under a key is its own ----

#[test]
fn a_nested_level_never_shares_the_keys_of_the_one_that_holds_it() {
    let src = "package Lv;\n\
        my $n = { job => 1, next => { job => 2 } };\n\
        print $n->{job}, $n->{next}{job};\n\
        my $cfg = { db => { host => 1 } };\n\
        my $db = $cfg->{db};\n\
        print $db->{host}, $cfg->{host};\n\
        my $x = {};\n\
        $x->{opts} = { a => 1 };\n\
        print $x->{opts}{a}, $x->{a};\n\
        1;\n";
    let path = PathBuf::from("/tmp/hk_levels.pm");
    let (store, idx) = indexed(&[("/tmp/hk_levels.pm", src)]);
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let f = Fixture { store, idx, queue: path.clone(), worker: path.clone() };
    let refs_of = |row: usize, token: &str, nth: usize| sites(&at(&f, &fa, &path, src, row, token, nth).references(), &path);
    // The outer `job` and the one a level down are two keys.
    assert_eq!(refs_of(2, "job", 0), vec![(1, col(src, 1, "job", 0)), (2, col(src, 2, "job", 0))]);
    assert_eq!(refs_of(2, "job", 1), vec![(1, col(src, 1, "job", 1)), (2, col(src, 2, "job", 1))]);
    // A variable holding the level reads its keys; the outer hash has none.
    assert_eq!(refs_of(5, "host", 0), vec![(3, col(src, 3, "host", 0)), (5, col(src, 5, "host", 0))]);
    assert_eq!(refs_of(5, "host", 1), vec![(5, col(src, 5, "host", 1))]);
    // A literal an element write stores is that element's level.
    assert_eq!(refs_of(8, "a", 0), vec![(7, col(src, 7, "a", 0)), (8, col(src, 8, "a", 0))]);
    assert_eq!(refs_of(8, "a", 1), vec![(8, col(src, 8, "a", 1))]);
}

#[test]
fn a_level_of_a_returned_hash_is_reached_from_another_file() {
    let conf = "package Conf;\nsub conf { return { name => 'q', limits => { depth => 2, name => 3 } } }\n1;\n";
    let user = "package User;\nuse Conf;\nsub depth { my $c = Conf::conf(); return $c->{limits}{depth} + $c->{limits}{name} }\n1;\n";
    let (cp, up) = (PathBuf::from("/tmp/hk_conf.pm"), PathBuf::from("/tmp/hk_user.pm"));
    let (store, idx) = indexed(&[("/tmp/hk_conf.pm", conf), ("/tmp/hk_user.pm", user)]);
    let fa = idx.workspace_file_for_test(&up).unwrap();
    let f = Fixture { store, idx, queue: cp.clone(), worker: up.clone() };
    let set = at(&f, &fa, &up, user, 2, "depth", 1);
    assert_eq!(sites(&set.definitions(), &cp), vec![(1, col(conf, 1, "depth", 0))]);
    let refs = set.references();
    assert_eq!(sites(&refs, &cp), vec![(1, col(conf, 1, "depth", 0))], "{refs:?}");
    assert_eq!(sites(&refs, &up), vec![(2, col(user, 2, "depth", 1))], "{refs:?}");
    // `name` a level down is not the outer `name`.
    let inner = at(&f, &fa, &up, user, 2, "name", 0).references();
    assert_eq!(sites(&inner, &cp), vec![(1, col(conf, 1, "name", 1))], "{inner:?}");
}

