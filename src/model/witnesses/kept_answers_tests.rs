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
    let key = super::registry::stored::key_of(&q, &ladder).unwrap();
    ReducerRegistry::with_defaults().residual_row(fa, &q, &key, &ladder)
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

/// An answer reads what a file declares, not only its witnesses: with `B`
/// declared here `SUPER::gone` stops at it, and with it gone the call goes
/// on. The two files hold the same witnesses, so only a stamp that covers
/// the declarations tells their stored rows, and their memo entries, apart.
#[test]
fn a_renamed_package_leaves_no_answer_behind() {
    let src = |last: &str| {
        format!(
            "package P;\nour @ISA = ('B', 'C');\nsub f {{ my $s = shift; $s->SUPER::gone(); return 1 }}\n\
             package C;\nsub gone {{ die 'x' }}\npackage {last};\n1;\n"
        )
    };
    let (b, d) = (build(&src("B")), build(&src("D")));
    assert_eq!(b.witnesses.sealed_fingerprint(), d.witnesses.sealed_fingerprint(), "only the declarations differ");
    assert_eq!(b.equations_stamp(), build(&src("B")).equations_stamp());
    assert_ne!(b.equations_stamp(), d.equations_stamp());
    assert_ne!(b.witnesses.id(), d.witnesses.id());
    let answers = |fa: &FileAnalysis| {
        let ctx = fa.bag_context(None);
        let ask = |att| format!("{:?}", ReducerRegistry::with_defaults().query(&fa.witnesses, &ReducerQuery::new(att, Some(&ctx))));
        fa.witnesses.attachments().map(ask).collect::<Vec<_>>()
    };
    assert_ne!(answers(&b), answers(&d), "and an answer turns on them");
}
