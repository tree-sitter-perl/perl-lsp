use super::*;
use crate::model::witnesses::WitnessBag;

const FIND: SymbolId = SymbolId(1);
const PROTECTED: SymbolId = SymbolId(2);

/// `my @protected = $self->find(…)` on line 17, asked for on line 19: `find`
/// is reached through its class, then its declaration, then its returns.
fn asked(site_row: Option<usize>) -> Records {
    let bag = WitnessBag::default().id();
    let at = |what, row| Asked { bag, what, row };
    let mut records = Records {
        asked: vec![
            at(What::Variable(PROTECTED), Some(18)),
            at(What::Other, Some(16)),
            at(What::Call, site_row),
            at(What::Method("RT::Crypt".into(), "find".into()), None),
            at(What::Callable(FIND), None),
            at(What::Callable(FIND), None),
        ],
        ..Default::default()
    };
    for (sid, name) in [(FIND, "find"), (PROTECTED, "@protected")] {
        records.declared.insert((bag, sid), Some(Declared { name: name.into(), file: Some("Crypt.pm".into()) }));
    }
    records
}

fn step(what: Option<&str>, row: Option<usize>) -> Step {
    Step { what: what.map(Into::into), row, file: Some("Crypt.pm".into()) }
}

#[test]
fn a_callable_is_told_once_by_its_class_where_it_is_called() {
    assert_eq!(
        asked(Some(16)).steps(),
        [step(Some("the call of find (RT::Crypt)"), Some(16)), step(None, Some(16)), step(Some("@protected"), Some(18))]
    );
}

#[test]
fn a_call_that_stands_on_no_line_is_told_without_one() {
    assert_eq!(asked(None).steps()[0], step(Some("the call of find (RT::Crypt)"), None));
}

#[test]
fn a_callable_asked_for_by_no_call_is_told_by_its_name() {
    let mut records = asked(Some(16));
    records.asked.drain(..4);
    assert_eq!(records.steps(), [Step { what: Some("find".into()), row: None, file: None }]);
}
