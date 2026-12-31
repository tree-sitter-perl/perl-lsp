//! A member access on a union receiver names the member on every arm, in
//! every projection.

use super::*;
use crate::index::module_index::ModuleIndex;
use std::sync::Arc;

const CAT: &str = "package Cat;\nsub new { bless {}, shift }\nsub sound { 'meow' }\n1;\n";
const BIRD: &str = "package Bird;\nsub new { bless {}, shift }\nsub sound { 'tweet' }\n1;\n";
const ZOO: &str = "package Zoo;\nuse Cat;\nuse Bird;\n\
sub pick { my $pet = rand() ? Cat->new : Bird->new; return $pet->sound; }\n\
sub cat { my $c = Cat->new; return $c->sound; }\n\
sub maybe { my $m = rand() ? Cat->new : rand() ? Bird->new : undef; return $m->sound; }\n1;\n";

struct Fixture {
    store: OpenDocs,
    idx: ModuleIndex,
    cat: PathBuf,
    bird: PathBuf,
    zoo: PathBuf,
}

fn fixture() -> Fixture {
    let store = OpenDocs::new();
    let idx = ModuleIndex::new_for_test();
    let (cat, bird, zoo) =
        (PathBuf::from("/tmp/un_cat.pm"), PathBuf::from("/tmp/un_bird.pm"), PathBuf::from("/tmp/un_zoo.pm"));
    for (p, src) in [(&cat, CAT), (&bird, BIRD), (&zoo, ZOO)] {
        idx.register_workspace_module(p.clone(), Arc::new(parse(src)));
        idx.insert_workspace_for_test(p.clone(), parse(src));
    }
    Fixture { store, idx, cat, bird, zoo }
}

fn at<'a>(f: &'a Fixture, fa: &'a FileAnalysis, path: &Path, row: usize, col: usize) -> CandidateSet<'a> {
    resolve(
        &f.store,
        fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.to_path_buf())),
        tree_sitter::Point { row, column: col },
        Some(&f.idx),
        OverrideScope::default(),
    )
}

fn in_file(locs: &[RefLocation], path: &Path, row: usize) -> bool {
    locs.iter().any(|l| matches!(&l.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(path)) && l.span.start.row == row)
}

use std::path::Path;

/// The `sound` in `$pet->sound`.
fn union_site(f: &Fixture) -> (Arc<FileAnalysis>, usize, usize) {
    let fa = f.idx.workspace_file_for_test(&f.zoo).unwrap();
    let line = ZOO.lines().nth(3).unwrap();
    (fa, 3, line.find("sound").unwrap())
}

#[test]
fn goto_def_on_a_union_receiver_offers_every_arm() {
    let f = fixture();
    let (fa, row, col) = union_site(&f);
    let defs = at(&f, &fa, &f.zoo, row, col).definitions();
    assert!(in_file(&defs, &f.cat, 2) && in_file(&defs, &f.bird, 2), "both arms' `sound`: {defs:?}");
}

#[test]
fn references_on_a_union_receiver_reach_every_arm() {
    let f = fixture();
    let (fa, row, col) = union_site(&f);
    let refs = at(&f, &fa, &f.zoo, row, col).references();
    assert!(in_file(&refs, &f.cat, 2) && in_file(&refs, &f.bird, 2), "both decls: {refs:?}");
    assert!(in_file(&refs, &f.zoo, 3), "the union site: {refs:?}");
    assert!(in_file(&refs, &f.zoo, 4), "Cat's own call: {refs:?}");
}

#[test]
fn an_arms_references_include_the_union_site() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.cat).unwrap();
    let col = CAT.lines().nth(2).unwrap().find("sound").unwrap();
    let refs = at(&f, &fa, &f.cat, 2, col).references();
    assert!(in_file(&refs, &f.zoo, 3), "`$pet` may be a Cat: {refs:?}");
    assert!(in_file(&refs, &f.zoo, 4), "{refs:?}");
    assert!(!in_file(&refs, &f.bird, 2), "Bird's own decl is not Cat's: {refs:?}");
}

#[test]
fn rename_on_a_union_receiver_renames_every_arm() {
    let f = fixture();
    let (fa, row, col) = union_site(&f);
    let edits = at(&f, &fa, &f.zoo, row, col).rename_edits("noise").expect("renames");
    let locs: Vec<RefLocation> = edits.into_iter().map(|(l, _)| l).collect();
    assert!(in_file(&locs, &f.cat, 2) && in_file(&locs, &f.bird, 2), "{locs:?}");
    assert!(in_file(&locs, &f.zoo, 3) && in_file(&locs, &f.zoo, 4), "{locs:?}");
}

#[test]
fn completion_on_a_union_offers_the_members_every_arm_has() {
    let fa = parse(
        "package Cat;\nsub new { bless {}, shift }\nsub sound { 1 }\nsub purr { 1 }\n\
         package Bird;\nsub new { bless {}, shift }\nsub sound { 1 }\nsub fly { 1 }\n\
         package main;\nmy $pet = rand() ? Cat->new : Bird->new;\n1;\n",
    );
    let ty = fa.inferred_type_via_bag("$pet", tree_sitter::Point { row: 10, column: 0 }).expect("typed");
    let labels: Vec<String> = fa
        .shared_members(&fa.dispatch_classes_of(&ty, None), |c| fa.complete_methods_for_class(c, None))
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(labels.iter().any(|l| l == "sound"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "purr" || l == "fly"), "{labels:?}");
}

#[test]
fn a_maybe_union_receiver_navigates_like_the_union() {
    // `Cat|Bird|undef` is `Optional(Union)`: the undef half adds no class.
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.zoo).unwrap();
    let col = ZOO.lines().nth(5).unwrap().rfind("sound").unwrap();
    let defs = at(&f, &fa, &f.zoo, 5, col).definitions();
    assert!(in_file(&defs, &f.cat, 2) && in_file(&defs, &f.bird, 2), "both arms' `sound`: {defs:?}");
}

#[test]
fn a_text_receiver_completes_what_every_arm_has() {
    let fa = parse(
        "package Cat;\nsub new { bless {}, shift }\nsub sound { 1 }\nsub purr { 1 }\n\
         package Bird;\nsub new { bless {}, shift }\nsub sound { 1 }\nsub fly { 1 }\n\
         package main;\nmy $pet = rand() ? Cat->new : Bird->new;\n1;\n",
    );
    let labels: Vec<String> = fa
        .complete_methods(Some(&fa.written_receiver_classes(Some(&crate::model::file_analysis::WrittenReceiver::name("$pet", tree_sitter::Point { row: 10, column: 0 })), None)), None)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(labels.iter().any(|l| l == "sound"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "purr" || l == "fly"), "{labels:?}");
}

#[test]
fn rename_from_one_arm_refuses_the_union_site() {
    // Renaming Cat's `sound` alone would leave `$pet->sound` calling a
    // method Cat no longer has whenever `$pet` is a Cat.
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.cat).unwrap();
    let col = CAT.lines().nth(2).unwrap().find("sound").unwrap();
    let err = at(&f, &fa, &f.cat, 2, col).rename_edits("noise").expect_err("refuses");
    assert!(err.contains("Bird") && err.contains("un_zoo.pm:4"), "{err}");
}

#[test]
fn rename_from_the_union_site_refuses_an_arm_it_does_not_cover() {
    // A second union site names Fish too: renaming Cat's and Bird's `sound`
    // together would still break it for a Fish.
    let store = OpenDocs::new();
    let idx = ModuleIndex::new_for_test();
    let fish = "package Fish;\nsub new { bless {}, shift }\nsub sound { 'blub' }\n1;\n";
    let tank = "package Tank;\nuse Cat;\nuse Fish;\n\
                sub pick { my $pet = rand() ? Cat->new : Fish->new; return $pet->sound; }\n1;\n";
    let files = [
        ("/tmp/un2_cat.pm", CAT),
        ("/tmp/un2_bird.pm", BIRD),
        ("/tmp/un2_fish.pm", fish),
        ("/tmp/un2_zoo.pm", ZOO),
        ("/tmp/un2_tank.pm", tank),
    ];
    for (p, src) in files {
        idx.register_workspace_module(PathBuf::from(p), Arc::new(parse(src)));
        idx.insert_workspace_for_test(PathBuf::from(p), parse(src));
    }
    let zoo = PathBuf::from("/tmp/un2_zoo.pm");
    let fa = idx.workspace_file_for_test(&zoo).unwrap();
    let col = ZOO.lines().nth(3).unwrap().find("sound").unwrap();
    let cs = resolve(
        &store,
        &fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(zoo.clone())),
        tree_sitter::Point { row: 3, column: col },
        Some(&idx),
        OverrideScope::default(),
    );
    let err = cs.rename_edits("noise").expect_err("refuses");
    assert!(err.contains("Fish") && err.contains("un2_tank.pm:4"), "{err}");
}

#[test]
fn linked_editing_never_co_edits_a_union_site_rename_refuses() {
    // From `$c->sound` (Cat's), `$pet->sound` in the same file is also
    // Bird's: rename refuses it, so typing must not rewrite it either.
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.zoo).unwrap();
    let col = ZOO.lines().nth(4).unwrap().find("sound").unwrap();
    let rows: Vec<usize> = at(&f, &fa, &f.zoo, 4, col).linked_editing_spans().iter().map(|s| s.start.row).collect();
    assert!(rows.contains(&4) && !rows.contains(&3), "{rows:?}");
}

#[test]
fn prepare_rename_on_one_arm_answers_the_union_refusal() {
    let f = fixture();
    let fa = f.idx.workspace_file_for_test(&f.cat).unwrap();
    let col = CAT.lines().nth(2).unwrap().find("sound").unwrap();
    let err = at(&f, &fa, &f.cat, 2, col).renameable().expect_err("refuses");
    assert!(err.contains("Bird") && err.contains("un_zoo.pm:4"), "{err}");
}

/// An unrelated class's same-named method comes first, so a hover that
/// fell back to the name would show it.
const HOVER_PETS: &str = "package Other;\nsub sound { 'other' }\n\
package Cat;\nsub new { bless {}, shift }\nsub sound { my ($self, $loud) = @_; 'meow' }\n\
package Bird;\nsub new { bless {}, shift }\nsub sound { my ($self, $pitch) = @_; 'tweet' }\n\
package main;\nmy $pet = rand() ? Cat->new : Bird->new;\nprint $pet->sound(1);\n1;\n";

#[test]
fn hover_on_a_union_receiver_shows_every_arm() {
    let fa = parse(HOVER_PETS);
    let col = HOVER_PETS.lines().nth(10).unwrap().find("sound").unwrap();
    let hover = fa.hover_info(tree_sitter::Point { row: 10, column: col }, HOVER_PETS, None).expect("hovers");
    assert!(hover.contains("*class Cat*") && hover.contains("*class Bird*"), "{hover}");
    assert!(!hover.contains("Other"), "not a class `$pet` can be: {hover}");
}

#[test]
fn signature_help_on_a_union_receiver_offers_every_arm() {
    let fa = parse(HOVER_PETS);
    let col = HOVER_PETS.lines().nth(10).unwrap().find('(').unwrap() + 1;
    let sigs = fa.signatures_for_call("sound", true, Some(&crate::model::file_analysis::WrittenReceiver::name("$pet", tree_sitter::Point { row: 10, column: col })), tree_sitter::Point { row: 10, column: col }, None);
    let mut params: Vec<Vec<String>> = sigs.iter().map(|s| s.params.iter().map(|p| p.name.clone()).collect()).collect();
    params.sort();
    assert_eq!(params, vec![vec!["$loud".to_string()], vec!["$pitch".to_string()]]);
}

const READER: &str = "package Reader;\nsub new { bless {}, shift }\nsub fetch { 1 }\nsub close { 1 }\n1;\n";
const WRITER: &str = "package Writer;\nsub new { bless {}, shift }\nsub put { 1 }\nsub close { 1 }\n1;\n";
const PIPE: &str = "package Pipe;\nuse Reader;\nuse Writer;\nsub run {\nmy ($x) = @_;\n\
if ($x->isa('Reader') && $x->isa('Writer')) {\n$x->fetch;\n$x->close;\n}\n}\n1;\n";

/// An index over a reader, a writer and `$x`, which is both.
fn pipe() -> (ModuleIndex, PathBuf, PathBuf, PathBuf) {
    let idx = ModuleIndex::new_for_test();
    let paths = ["/tmp/both_reader.pm", "/tmp/both_writer.pm", "/tmp/both_pipe.pm"].map(PathBuf::from);
    for (p, src) in paths.iter().zip([READER, WRITER, PIPE]) {
        idx.register_workspace_module(p.clone(), Arc::new(parse(src)));
        idx.insert_workspace_for_test(p.clone(), parse(src));
    }
    let [reader, writer, pipe] = paths;
    (idx, reader, writer, pipe)
}

/// The rows renaming the token at `row`, `col` of `path` edits, by file.
fn renamed(idx: &ModuleIndex, path: &Path, row: usize, col: usize) -> Result<Vec<(String, usize)>, String> {
    let store = OpenDocs::new();
    let fa = idx.workspace_file_for_test(&path.to_path_buf()).unwrap();
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.to_path_buf()));
    let edits = resolve(&store, &fa, key, tree_sitter::Point { row, column: col }, Some(idx), OverrideScope::default()).rename_edits("other")?;
    let mut rows: Vec<(String, usize)> = edits
        .into_iter()
        .map(|(l, _)| match &l.key {
            FileKey::Path(p) => (p.file_stem().unwrap().to_string_lossy().into_owned(), l.span.start.row),
            other => panic!("{other:?}"),
        })
        .collect();
    rows.sort();
    Ok(rows)
}

#[test]
fn a_method_one_class_of_an_object_has_renames_with_its_calls() {
    let (idx, reader, _, pipe) = pipe();
    let fetch = [("both_pipe".to_string(), 6), ("both_reader".to_string(), 2)];
    assert_eq!(renamed(&idx, &reader, 2, 4).as_deref(), Ok(&fetch[..]));
    assert_eq!(renamed(&idx, &pipe, 6, 4).as_deref(), Ok(&fetch[..]));
}

#[test]
fn a_method_both_classes_of_an_object_have_renames_in_both() {
    let (idx, reader, _, pipe) = pipe();
    let close = [("both_pipe".to_string(), 7), ("both_reader".to_string(), 3), ("both_writer".to_string(), 3)];
    assert_eq!(renamed(&idx, &pipe, 7, 4).as_deref(), Ok(&close[..]));
    // Reader's alone would leave `$x->close` to Writer's.
    let refused = renamed(&idx, &reader, 3, 4).expect_err("refuses");
    assert!(refused.contains("Writer") && refused.contains("both_pipe.pm:8"), "{refused}");
}

#[test]
fn completion_on_an_object_of_two_classes_offers_the_methods_of_each() {
    let (idx, _, _, pipe) = pipe();
    let fa = idx.workspace_file_for_test(&pipe).unwrap();
    let receiver = crate::model::file_analysis::WrittenReceiver::name("$x", tree_sitter::Point { row: 7, column: 0 });
    let mut labels: Vec<String> =
        fa.complete_methods(Some(&fa.written_receiver_classes(Some(&receiver), Some(&idx))), Some(&idx))
            .into_iter()
            .filter(|c| !c.member_rank.is_some_and(|r| r.waits_for_prefix()))
            .map(|c| c.label)
            .collect();
    labels.sort();
    assert_eq!(labels, ["close", "fetch", "new", "put"]);
}
