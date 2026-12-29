//! Tests for `comes_back.rs`: which names of a file come back.

use super::comes_back::names_that_come_back;

/// The names of `subs` proven to come back. A written `return` comes
/// back whatever runs before it, so a body whose calls matter here falls
/// off its end.
fn proven(subs: &str, names: &[&str], never: &[&str]) -> Vec<String> {
    let source = format!("package P;\n{subs}\n1;\n");
    let tree = crate::build::builder::create_parser().parse(&source, None).expect("parse");
    let fa = crate::build::builder::build(&tree, source.as_bytes());
    let found = names_that_come_back(&fa.witnesses, fa.symbols(), &|n| never.contains(&n));
    names.iter().filter(|n| found.contains(**n)).map(|n| n.to_string()).collect()
}

/// Subs that reach each other come back by the way out that calls none
/// of them; one whose every way out calls itself is not proven to.
#[test]
fn a_recursion_comes_back_by_its_way_out() {
    let subs = "sub ping { my ($self, $n) = @_; return 1 unless $n; $self->pong($n - 1); 2 }\n\
                sub pong { my ($self, $n) = @_; $self->ping($n); 3 }\n\
                sub spin { my ($self) = @_; $self->spin; 4 }";
    assert_eq!(proven(subs, &["ping", "pong", "spin"], &[]), ["ping", "pong"]);
}

/// Calls are taken by name: one callable of the name staying away, here
/// or in another file, leaves the name and what must call it unproven.
#[test]
fn a_name_one_callable_stays_away_from_is_not_proven() {
    let subs = "sub stop { die 'x' }\nsub go { my ($self) = @_; $self->stop; 1 }\n\
                sub far { my ($self) = @_; $self->leave; 1 }\nsub ok { my ($self) = @_; $self->other; 1 }\n\
                package Q;\nsub stop { return 1 }";
    let names = ["stop", "go", "far", "ok"];
    assert_eq!(proven(subs, &names, &["leave"]), ["ok"]);
    assert_eq!(proven(subs, &names, &[]), ["far", "ok"]);
}

/// A bag tells its names by the index asked under, as it stands then, and by
/// the file alone where there is none: neither answer stands in for the other.
#[test]
fn a_bag_tells_its_names_by_the_index_asked_under() {
    let built = |source: &str| {
        let tree = crate::build::builder::create_parser().parse(source, None).expect("parse");
        crate::build::builder::build(&tree, source.as_bytes())
    };
    let fa = built("package P;\nsub far { my ($self) = @_; $self->leave; 1 }\nsub near { my ($self) = @_; $self->other; 1 }\n1;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let told = |index| {
        let names = fa.witnesses.names_that_come_back(fa.symbols(), &super::IndexReads::new(index));
        ["far", "near"].map(|n| names.contains(n))
    };
    assert_eq!(told(None), [true, true]);
    assert_eq!(told(Some(&idx)), [true, true]);
    let quits = built("package Quits;\nsub leave { die 'x' }\n1;\n");
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Quits.pm"), std::sync::Arc::new(quits));
    assert_eq!(told(Some(&idx)), [false, true]);
    assert_eq!(told(None), [true, true]);
}
