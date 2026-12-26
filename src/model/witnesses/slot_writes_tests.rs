//! What a slot of an object holds after the writes below it, wherever in the
//! class they stand (`AuxOp::Relay`, `lay_writes`).

/// What `sub` of the class returns, as it is shown.
pub(super) fn returned<const N: usize>(src: &str, subs: [&str; N]) -> [String; N] {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    subs.map(|sub| fa.render_type(&fa.sub_return_type_at_arity(sub, None).unwrap_or_else(|| panic!("{sub} answers"))))
}

/// Each write runs or not, in any order. A key only some writes make may be
/// missing; a path under one key is written whole; one key written twice holds
/// either value.
#[test]
fn a_slot_holds_what_the_writes_under_its_keys_leave() {
    let [keys, twice, paths, pushed] = returned(
        r#"package R;
sub new { my ($c, $k) = @_; my $s = bless {}, $c;
  $s->{keys}{a} = 1; $s->{keys}{b} = 'x';
  $s->{twice}{a} = 1; $s->{twice}{a} = 'x';
  $s->{paths}{a}{x} = 1; $s->{paths}{a}{y} = 'x'; $s->{paths}{b}{x} = 2;
  push @{ $s->{pushed}{a} }, 1; push @{ $s->{pushed}{a} }, 'x'; push @{ $s->{pushed}{b} }, 2;
  return $s }
sub keys_of { my $s = shift; return $s->{keys} }
sub twice { my $s = shift; return $s->{twice} }
sub paths { my $s = shift; return $s->{paths} }
sub pushed { my $s = shift; return $s->{pushed} }
"#,
        ["keys_of", "twice", "paths", "pushed"],
    );
    assert_eq!(keys, "{ a: Hopefully<Numeric|…>, b: Hopefully<String|…>, … }|…");
    assert_eq!(twice, "{ a: Hopefully<Numeric|String|…>, … }|…");
    assert_eq!(paths, "{ a: Hopefully<{ x: Hopefully<Numeric|…>, y: Hopefully<String|…>, … }|…>, b: Hopefully<{ x: Numeric, … }|…>, … }|…");
    assert_eq!(pushed, "{ a: Hopefully<Sequence<Numeric|String, Numeric|String…>|…>, b: Hopefully<Sequence<Numeric, Numeric…>|…>, … }|…");
}

/// A push under a key goes by what the key holds already, whichever write put
/// it there: a list set whole, a key not known (which leaves the list open), or
/// another push. A `delete` takes no other key away.
#[test]
fn a_push_under_a_key_adds_to_what_other_writes_left_there() {
    let [set, computed, deleted, object, deep] = returned(
        r#"package R;
sub new { my ($c, $k) = @_; my $s = bless {}, $c;
  $s->{set}{a} = ['x']; push @{ $s->{set}{a} }, 1;
  $s->{computed}{$k} = ['x']; push @{ $s->{computed}{a} }, 1;
  $s->{deleted}{a} = 1; delete $s->{deleted}{b};
  $s->{object}{a} = R->new; push @{ $s->{object}{a}{x} }, 1;
  push @{ $s->{deep}{a}{x} }, 1;
  return $s }
sub set { my $s = shift; return $s->{set} }
sub computed { my $s = shift; return $s->{computed} }
sub deleted { my $s = shift; return $s->{deleted} }
sub object { my $s = shift; return $s->{object} }
sub deep { my $s = shift; return $s->{deep} }
"#,
        ["set", "computed", "deleted", "object", "deep"],
    );
    assert_eq!(set, "{ a: Hopefully<Sequence<Numeric|String, Numeric…>|…>, … }|…");
    assert_eq!(computed, "{ a: Hopefully<Sequence<Numeric, Numeric…>|…>, … }|…");
    assert_eq!(deleted, "{ a: Hopefully<Numeric|…>, … }|…");
    // What else stands under a key, an object here, is no part of the hash
    // the push goes into.
    assert_eq!(object, "{ a: Hopefully<R|{ x: Sequence<Numeric, Numeric…>, … }|…>, … }|…");
    assert_eq!(deep, "{ a: Hopefully<{ x: Sequence<Numeric, Numeric…>, … }|…>, … }|…");
}

/// Writes at places of a list run or not, in any order, so the list is of
/// unknown length and any of its places may hold what any of them wrote. One
/// from the end makes no list, and a map keeps no part of a list write.
#[test]
fn a_slot_holds_one_list_of_what_its_index_writes_leave() {
    let [places, below, grid, mixed] = returned(
        r#"package R;
sub new { my ($c, $k) = @_; my $s = bless {}, $c;
  $s->{places}[0] = 1; $s->{places}[3] = 'x'; $s->{places}[7] = $c->new;
  $s->{below}[0]{a} = 1; $s->{below}[0]{b} = 'x'; $s->{below}[2]{a} = 'y';
  $s->{grid}[1][2] = 1; $s->{grid}[2][5] = 'x';
  $s->{mixed}{k} = 1; $s->{mixed}[1] = 'x'; $s->{mixed}[2] = 'y'; $s->{mixed}[-1] = 2;
  return $s }
sub places { my $s = shift; return $s->{places} }
sub below { my $s = shift; return $s->{below} }
sub grid { my $s = shift; return $s->{grid} }
sub mixed { my $s = shift; return $s->{mixed} }
"#,
        ["places", "below", "grid", "mixed"],
    );
    assert_eq!(places, "ArrayRef[Numeric|String|R|…]|…");
    assert_eq!(below, "ArrayRef[{ a: Hopefully<Numeric|String|…>, b: Hopefully<String|…>, … }|…]|…");
    assert_eq!(grid, "ArrayRef[ArrayRef[Maybe<Numeric|String>]|…]|…");
    assert_eq!(mixed, "{ k: Hopefully<Numeric|…>, … }|ArrayRef[Numeric|String|…]|…");
}
