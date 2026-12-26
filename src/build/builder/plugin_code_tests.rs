//! What plugin code gives the call that asks.

use super::plugin_code::CodeTexts;
use crate::model::file_analysis::InferredType;

#[test]
fn dbg_types() {
    for t in ["DBIx::Class::Schema->connect->resultset('A::Result::B')", "DBIx::Class::Schema->resultset('A::Result::B')", "DBIx::Class::Schema->resultset('A::Result::B')->next","[A->new, B->new]", "Foo::Bar", "'Foo::Bar'", "\"\"", r"\my @a", "A->new, B->new", "wantarray ? (A->new) : [A->new]", "sub { }", "{}", r"my %h; \%h"] {
        let mut c = CodeTexts::default();
        c.value(&t.into(), None);
        let code = c.analysed();
        let (fa, s) = code.sub(0).unwrap();
        eprintln!("{t}: {:?}", fa.symbol_return_type_stated(s, None));
        let _ = InferredType::Undef;
    }
}
