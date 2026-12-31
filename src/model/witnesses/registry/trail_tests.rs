use super::*;
use crate::model::witnesses::WitnessBag;

const FIND: SymbolId = SymbolId(1);
/// The call of `find`, in the tally.
const FIND_CALLED: u64 = 7;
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
            at(What::Call(FIND_CALLED), site_row),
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
        asked(Some(16)).steps(|key| (key == FIND_CALLED).then_some(900)),
        [step(Some("the call of find (RT::Crypt), asked 900 times"), Some(16)), step(None, Some(16)), step(Some("@protected"), Some(18))]
    );
}

#[test]
fn a_call_that_stands_on_no_line_is_told_without_one() {
    assert_eq!(asked(None).steps(|_| None)[0], step(Some("the call of find (RT::Crypt)"), None));
}

#[test]
fn a_callable_asked_for_by_no_call_is_told_by_its_name() {
    let mut records = asked(Some(16));
    records.asked.drain(..4);
    assert_eq!(records.steps(|_| None), [Step { what: Some("find".into()), row: None, file: None }]);
}

/// Each call finds its method through the class, the declaration and its
/// returns.
#[test]
fn a_call_is_counted_once_however_it_finds_its_method() {
    let source = "package Box;\nsub new { my $class = shift; return bless {}, $class }\nsub size { return 7 }\nmy $box = Box->new;\nmy $n = $box->size;\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let fa = crate::build::builder::build(&parser.parse(source, None).unwrap(), source.as_bytes());
    let _pass = crate::util::slow_files::pass(crate::util::slow_files::Work::Checking, std::path::Path::new("Box.pm"));
    assert_eq!(fa.inferred_type_via_bag("$n", Point::new(5, 0)), Some(InferredType::Numeric));
    assert_eq!(tally::most(5).to_string(), "2 calls asked: new (Box) once, size (Box) once");
}

/// `last` calls `same` in two places on what `last` itself returns, so both
/// wait for one solve: the second finds the answer of the first, and is an
/// ask all the same.
#[test]
fn a_call_answered_from_memory_is_asked_too() {
    let source = "package Box;\nsub new { my $class = shift; return bless {}, $class }\nsub same { return $_[0] }\nsub last { my $self = shift; return $self if $self->{end}; my $o = $self->last; return $o->{a} ? $o->same : $o->same }\nmy $n = Box->new->last;\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let fa = crate::build::builder::build(&parser.parse(source, None).unwrap(), source.as_bytes());
    let _pass = crate::util::slow_files::pass(crate::util::slow_files::Work::Checking, std::path::Path::new("Box.pm"));
    fa.inferred_type_via_bag("$n", Point::new(5, 0));
    let asked = tally::most(5).named;
    assert_eq!(asked.iter().find(|(name, _)| name == "same (Box)"), Some(&("same (Box)".to_string(), 2)), "{asked:?}");
}
