//! What one residual run of a file hands the next (`stored::Kept`), and
//! the stamp a stored row carries.

use super::*;
use crate::model::file_analysis::FileAnalysis;

fn build(src: &str) -> FileAnalysis {
    let mut p = crate::build::builder::create_parser();
    let tree = p.parse(src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.set_origin(Some(std::path::Path::new("/w/Edit.pm")));
    fa
}

fn row(fa: &FileAnalysis, owner: &str, name: &str) -> super::super::solver::stored::StoredRow {
    let att = WitnessAttachment::returns_of(owner.to_string(), name.to_string());
    let q = ReducerQuery::new(&att, None).with_receiver(Some(InferredType::ClassName(owner.into())));
    let ladder = ClassLadder::of(&att).expect("a member has a ladder");
    ReducerRegistry::with_defaults().residual_row(&fa.witnesses, &fa.bag_context(None), &q, &ladder)
}

/// An edited file answers from its own equations, though the scope still holds
/// the answer it gave before the edit.
#[test]
fn an_edited_file_at_its_old_address_answers_from_its_new_equations() {
    let _scope = FoldMemoScope::enter();
    let returned = |fa: &FileAnalysis| match row(fa, "Acme::Edit", "pick") {
        super::super::solver::stored::StoredRow::System(s) => super::super::solver::stored::load(&s),
        row => panic!("`pick` returns a value: {row:?}"),
    };
    let mut open = Box::new(build("package Acme::Edit;\nsub pick { return 1 }\n1;\n"));
    assert_eq!(returned(&open), Some(InferredType::Numeric));
    *open = build("package Acme::Edit;\nsub pick { return [1] }\n1;\n");
    assert_eq!(returned(&open), Some(InferredType::tuple_of(vec![InferredType::Numeric], None, crate::model::file_analysis::ListForm::Ref)));
}

/// The runs of one memo scope hand each other what they solved, and the scope
/// takes it along when it closes.
#[test]
fn kept_answers_live_as_long_as_their_scope() {
    let fa = build("package Acme::Keep;\nsub pick { return 1 }\n1;\n");
    let kept = || {
        let bag = fa.witnesses.id();
        with_scope_held(|kept: &mut stored::Kept| {
            let answers = kept.take(bag);
            let n = answers.len();
            kept.put(bag, answers);
            n
        })
    };
    {
        let _scope = FoldMemoScope::enter();
        row(&fa, "Acme::Keep", "pick");
        assert!(kept() > 0, "the next run in the scope starts from these");
    }
    let _scope = FoldMemoScope::enter();
    assert_eq!(kept(), 0);
}

/// An answer reads what a file declares, not only its witnesses: a `C` or
/// a child of it beside an `E` is just that where `E` is a kind of `C`, and
/// both arms where it is not. The two
/// files hold the same witnesses, so only a stamp that covers the
/// declarations tells their stored rows, and their memo entries, apart.
#[test]
fn a_changed_parent_leaves_no_answer_behind() {
    let src = |parent: &str| {
        format!(
            "package P;\nsub f {{ my ($x) = @_; if ($x->isa('C')) {{ return $x }} return bless({{}}, 'E') }}\n\
             package C;\npackage D;\nclass E :isa({parent});\n1;\n"
        )
    };
    let (c, d) = (build(&src("C")), build(&src("D")));
    assert_eq!(c.witnesses.sealed_fingerprint(), d.witnesses.sealed_fingerprint(), "only the declarations differ");
    assert_eq!(c.equations_stamp(), build(&src("C")).equations_stamp());
    assert_ne!(c.equations_stamp(), d.equations_stamp());
    assert_ne!(c.witnesses.id(), d.witnesses.id());
    let answers = |fa: &FileAnalysis| {
        let ctx = fa.bag_context(None);
        let ask = |att| format!("{:?}", ReducerRegistry::with_defaults().query(&fa.witnesses, &ReducerQuery::new(att, Some(&ctx))));
        fa.witnesses.attachments().map(ask).collect::<Vec<_>>()
    };
    assert_ne!(answers(&c), answers(&d), "and an answer turns on them");
}

/// A row's receiver is free, so no system that reads it is solved in the run
/// that records the row, and the row keeps no case of its calls: a reader
/// fills them. Methods that call each other in loops are one such system, and
/// filling it for each frame met inside makes the run grow with its square.
#[test]
fn a_recording_run_fills_no_system_it_cannot_solve() {
    use crate::util::query_budget::{self as budget, Budgets};
    let work = |n: usize| {
        let mut src = String::from("package Num;\nsub new { my $class = shift; return bless { v => $_[0] }, $class }\n");
        for i in 0..n {
            let (next, after) = ((i + 1) % n, (i + 2) % n);
            src += &format!(
                "sub m{i} {{\n    my ($self, $y) = @_;\n    my $x = $self->{{v}} ? $self : Num->new($y);\n    \
                 while ($y) {{\n        $x = $x->m{next}($y);\n        $y = $x->m{after}($self);\n    }}\n    return $x;\n}}\n"
            );
        }
        let fa = build(&(src + "1;\n"));
        budget::with_budgets(Budgets::UNBOUNDED, || {
            let _query = budget::enter();
            row(&fa, "Num", "m0");
            budget::used().work
        })
    };
    // 400 with the systems left to the reader, 38,852 with each filled here
    let six = work(6);
    assert!((1..2_000).contains(&six), "{six} for six methods");
}

/// A walk the index moved under still holds the epoch it began in. What the
/// memo has learned since is of the newer epoch, and stays.
#[test]
fn a_walk_begun_before_the_index_moved_empties_no_memo() {
    let bag = WitnessBag::default();
    let _scope = FoldMemoScope::enter();
    let stamp = |epoch| FoldMemoStamp { bag: Some(bag.id()), epoch: Some(epoch) };
    with_current_memo(&stamp(2), |memo| memo.lanes_refused.insert(7));
    assert_eq!(with_current_memo(&stamp(1), |_| ()), None);
    assert_eq!(with_current_memo(&stamp(2), |memo| memo.lanes_refused.contains(&7)), Some(true));
    // The index moving on does empty it.
    assert_eq!(with_current_memo(&stamp(3), |memo| memo.lanes_refused.contains(&7)), Some(false));
}

/// An unknown is of the run that made it. What a run laid of a place's writes
/// is kept for others only where it names none, and for itself until one it
/// names has a value.
#[test]
fn a_write_fold_is_not_kept_past_the_unknowns_it_names() {
    let fa = build("package Acme::Laid;\nsub pick { return 1 }\n1;\n");
    let _scope = FoldMemoScope::enter();
    let att = WitnessAttachment::returns_of("Acme::Laid".to_string(), "pick".to_string());
    let q = ReducerQuery::new(&att, None);
    let run = || QueryState::new(None);
    let kept = |home: &FoldHome, keep: &mut QueryState, value: InferredType| {
        let fk = (fold_memo_key(visited_key(&fa.witnesses, &q), &q), Vec::new(), Vec::new());
        let fold = WriteFold {
            laid: [0].into_iter().collect(),
            seen: Listed::default(),
            grown: vec![(0, value)],
            current: None,
            last_effective: None,
            prev: None,
            run: None,
            bare: 0,
        };
        keep.keep_write_fold(home, fk.clone(), fold, &Default::default(), Paid::of(None));
        fk
    };
    let memo = FoldHome::Memo(fold_memo_stamp(&fa.witnesses, &q).expect("a scope is open"));
    let mut first = run();
    let fk = kept(&memo, &mut first, InferredType::pending(5));
    assert!(run().write_folds_of(&memo, &fk, &[0]).is_empty());
    let fk = kept(&memo, &mut first, InferredType::String);
    assert_eq!(run().write_folds_of(&memo, &fk, &[0]).len(), 1);

    let fk = kept(&FoldHome::Run, &mut first, InferredType::pending(5));
    assert_eq!(first.write_folds_of(&FoldHome::Run, &fk, &[0]).len(), 1);
    first.settled.insert(5, Some(InferredType::String));
    assert!(first.write_folds_of(&FoldHome::Run, &fk, &[0]).is_empty());
}
