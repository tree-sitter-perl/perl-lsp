//! What a read of one element of an array answers: what stands at that place,
//! whatever was written, taken or added beside it (`PartOrder`,
//! `solver/value/focus.rs`).

use super::slot_writes_tests::returned;

const CLASSES: &str = "package A; sub new { bless {}, shift }\npackage B; sub new { bless {}, shift }\npackage R;\n";

/// Of a list of known length each place keeps its own value, and what moves
/// the elements moves the reads with them.
#[test]
fn an_element_of_a_known_list_is_read_at_its_place() {
    let subs = r#"
sub shifted { my @k = (A->new, B->new, 1); shift @k; return $k[0] }
sub unshifted { my @k = (A->new, 1); unshift @k, B->new; return $k[1] }
sub last_one { my @k = (1, B->new, A->new); return $k[-1] }
sub pushed { my @k = (1); $k[1] = A->new; push @k, B->new; return $k[2] }
sub test { my ($s) = @_; my @k = (1, B->new); if ($s->{x}) { $k[1] = A->new } return $k[1] }
"#;
    let answers = returned(&format!("{CLASSES}{subs}"), ["shifted", "unshifted", "last_one", "pushed", "test"]);
    assert_eq!(answers, ["B", "A", "A", "B", "A|B"]);
}

/// A list long enough that the places nobody asks for go by one name: each
/// place beside a write, and at either end, still holds its own.
#[test]
fn an_element_of_a_long_list_is_read_past_writes_beside_it() {
    let subs = r#"
sub run { my @k = (1, 1, 1, 1, 1, A->new, 1, 1, 1, 1, 1, 1, 1, 1, 1);
  $k[9] = B->new; push @k, 'x';
  return [$k[5], $k[8], $k[9], $k[15]] }
sub either { my ($s) = @_; my @k = (1, 1, 1, 1, 1, A->new, 1, 1, 1, 1, 1, 1);
  if ($s->{x}) { $k[9] = B->new } else { push @k, 'x' }
  return [$k[5], $k[8], $k[9]] }
"#;
    let answers = returned(&format!("{CLASSES}{subs}"), ["run", "either"]);
    assert_eq!(answers, ["Sequence<A, Numeric, B, String>", "Sequence<A, Numeric, Numeric|B>"]);
}

/// Of a list nothing says the length of, an element handed out may be
/// anything after, and a write to it or beside it is what is known: such a
/// list has one type for all its elements.
#[test]
fn an_element_of_an_unknown_list_is_read_with_what_was_written() {
    let subs = r#"
sub handed { my (@k) = @_; f($k[1]); f($k[2]); $k[1] = A->new; return $k[1] }
sub test { my ($s, @k) = @_; if ($s->{x}) { $k[1] = A->new } return $k[1] }
sub first { my ($s, @k) = @_; f($k[1]); f($k[2]); if ($s->{x}) { $k[1] = A->new } if ($s->{y}) { $k[2] = B->new } return $k[1] }
sub nested { my ($k) = @_; $k->{l}[0] = A->new; f($k->{l}[0]); return $k->{l}[0] }
"#;
    let answers = returned(&format!("{CLASSES}{subs}"), ["handed", "test", "first", "nested"]);
    assert_eq!(answers, ["A|…", "A|…", "A|B|…", "A|…"]);
}
