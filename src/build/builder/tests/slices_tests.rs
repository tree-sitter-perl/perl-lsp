//! Slices of an array, a hash and a list, and what `splice`, `delete` and
//! `pop` take out of a container (`docs/adr/sequence-types.md` §List
//! operators).

use super::*;

/// What `f` returns, as a hover writes it. `@l` holds a cart, a dog and a
/// number, `%h` a cart at `a` and a dog at `b`.
fn returns(body: &str) -> String {
    let fa = build_fa(&format!(
        "package Cart; sub new {{ bless {{}}, shift }}\n\
         package Dog; sub new {{ bless {{}}, shift }}\n\
         package main;\n\
         sub two {{ return (Cart->new, Dog->new) }}\n\
         sub f {{ my ($in, @in) = @_; my @l = (Cart->new, Dog->new, 3); my %h = (a => Cart->new, b => Dog->new);\n{body} }}\n1;\n"
    ));
    let t = fa.sub_return_type_at_arity("f", None).unwrap_or_else(|| panic!("`{body}` has no return type"));
    fa.render_type(&t)
}

#[test]
fn an_array_slice_is_the_elements_it_names() {
    assert_eq!(returns("my @s = @l[0, 1]; return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my @s = @l[1, 0]; return $s[0]"), "Dog");
    assert_eq!(returns("my @s = @l[-1, 0]; return @s"), "Sequence<Numeric, Cart>");
    assert_eq!(returns("my @s = @l[qw(1 0)]; return @s"), "Sequence<Dog, Cart>");
    assert_eq!(returns("my $r = [Cart->new, Dog->new, 3]; my @s = @$r[0, 1]; return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my $r = [Cart->new, Dog->new, 3]; my @s = $r->@[0, 1]; return @s"), "Sequence<Cart, Dog>");
}

#[test]
fn an_array_slice_past_the_end_is_undef() {
    assert_eq!(returns("my @s = @l[2, 3]; return @s"), "Sequence<Numeric, Undef>");
}

#[test]
fn a_slice_by_a_written_range_has_one_element_per_step() {
    assert_eq!(returns("my @s = @l[0 .. 1]; return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my @s = @l[-2 .. -1]; return @s"), "Sequence<Dog, Numeric>");
    assert_eq!(returns("my @s = @l[2, 0 .. 1]; return @s"), "Sequence<Numeric, Cart, Dog>");
}

#[test]
fn a_hash_slice_is_the_values_of_its_keys() {
    assert_eq!(returns("my @s = @h{qw(a b)}; return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my @s = @h{'b', 'a'}; return $s[0]"), "Dog");
    assert_eq!(returns("my ($x, $y) = @h{qw(a b)}; return $y"), "Dog");
    assert_eq!(returns("my $r = { a => Cart->new, b => Dog->new }; my ($x, $y) = @{$r}{qw(a b)}; return $y"), "Dog");
    assert_eq!(returns("my $r = { a => Cart->new, b => Dog->new }; my ($x, $y) = $r->@{qw(a b)}; return $y"), "Dog");
}

#[test]
fn a_key_value_slice_is_a_hash_of_the_keys_it_names() {
    assert_eq!(returns("my %s = %h{'b'}; return %s"), "{ b: Dog }");
    assert_eq!(returns("my %s = %h{qw(a b)}; return %s"), "{ a: Cart, b: Dog }");
    assert_eq!(returns("my %s = %l[0, 1]; return %s"), "{ 0: Cart, 1: Dog }");
}

#[test]
fn a_list_slice_is_the_positions_it_names() {
    assert_eq!(returns("my @s = (Cart->new, Dog->new)[1, 0]; return @s"), "Sequence<Dog, Cart>");
    assert_eq!(returns("my ($x) = (two())[1, 0]; return $x"), "Dog");
    assert_eq!(returns("my @s = (3, two())[0 .. 1]; return @s"), "Sequence<Numeric, Cart>");
}

/// A slice by one key is written for its element, so it is that element
/// wherever one value stands.
#[test]
fn a_slice_by_one_key_is_the_element() {
    assert_eq!(returns("my $x = (two())[1]; return $x"), "Dog");
    assert_eq!(returns("my $r = { x => (two())[1], y => 3 }; return $r"), "{ x: Dog, y: Numeric }");
    assert_eq!(returns("my ($x) = @h{b}; return $x"), "Dog");
    assert_eq!(returns("my $x = $l[1]; return $x"), "Dog");
}

/// Read as one value, a slice is its last element.
#[test]
fn a_slice_read_as_one_value_is_its_last_element() {
    assert_eq!(returns("my $x = @l[0, 1]; return $x"), "Dog");
    assert_eq!(returns("my $x = @h{qw(b a)}; return $x"), "Cart");
}

/// `(stat $f)[7, 9]` of a file that is not there gives no values, not two
/// undefs, so the test on it may go either way.
#[test]
fn a_slice_of_a_list_that_may_be_empty_may_be_empty() {
    let body = "my @s = (@in)[0, 1]; return 'none' unless @s; return 3";
    assert_eq!(returns(body), "Numeric|'none'");
    assert_eq!(returns("my @s = ()[0, 1]; return scalar(@s) ? 3 : 'none'"), "'none'");
}

/// A list of keys gives as many values as it has, and any of them may name
/// nothing.
#[test]
fn a_slice_by_a_list_of_keys_holds_any_of_the_values() {
    assert_eq!(returns("my @s = @h{@in}; return @s"), "ArrayRef[Maybe<Cart|Dog>]");
    assert_eq!(returns("my @s = @h{keys %h}; return @s"), "ArrayRef[Maybe<Cart|Dog>]");
}

/// A key in a variable picks what an element read by it gives.
#[test]
fn a_hash_slice_by_a_variable_key_is_that_elements_read() {
    assert_eq!(returns("my $k = 'b'; my @s = @h{$k, 'a'}; return @s"), "Sequence<Dog, Cart>");
    assert_eq!(returns("my $k = 'b'; my ($x) = @h{$k}; return $x"), "Dog");
    assert_eq!(returns("my $k = $in ? 'a' : 'b'; my $r = { a => Cart->new, b => Dog->new, c => 3 }; my ($n, $x) = @{$r}{'c', $k}; return $x"), "Cart|Dog");
}

/// No type says which number a variable holds, so an index in one picks any
/// of the values, or undef past the end.
#[test]
fn an_array_slice_by_a_variable_index_is_that_elements_read() {
    assert_eq!(returns("my $x = $l[$in]; return $x"), "Hopefully<Numeric|Cart|Dog>");
    assert_eq!(returns("my ($x) = @l[$in]; return $x"), "Hopefully<Numeric|Cart|Dog>");
    assert_eq!(returns("my @s = @l[$in, 0]; return @s"), "Sequence<Maybe<Numeric|Cart|Dog>, Cart>");
    assert_eq!(returns("my $r = [Cart->new, Cart->new]; my ($n, $x) = @{$r}[0, $in]; return $x"), "Maybe<Cart>");
}

/// A bareword is a key where it stands alone in the braces. In a list it is
/// a call.
#[test]
fn a_bareword_in_a_list_of_keys_names_no_key() {
    let src = "use constant A => 'b';\nmy %h = (A => 1, b => 2);\nmy @s = @h{A, 'b'};\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    let at = src.find("@h{A").unwrap();
    let slice = tree.root_node().descendant_for_byte_range(at, at + "@h{A, 'b'}".len()).unwrap();
    let (_, keys) = crate::cst::hash_slice_keys(slice, src.as_bytes()).expect("a hash slice");
    assert_eq!(keys.into_iter().map(|(k, _)| k).collect::<Vec<_>>(), ["b"]);
}

#[test]
fn splice_gives_the_values_it_takes_out() {
    assert_eq!(returns("my @s = splice(@l, 0, 2); return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my @s = splice(@l, 1); return @s"), "Sequence<Dog, Numeric>");
    assert_eq!(returns("my @s = splice(@l, -2, 1); return @s"), "Sequence<Dog>");
    assert_eq!(returns("my @s = splice(@l, 0, -1); return @s"), "Sequence<Cart, Dog>");
    assert_eq!(returns("my @s = splice @l; return @s"), "Sequence<Cart, Dog, Numeric>");
    assert_eq!(returns("my @s = splice(@l, 2, 5); return @s"), "Sequence<Numeric>");
}

#[test]
fn splice_read_as_one_value_is_the_last_it_took() {
    assert_eq!(returns("my $x = splice(@l, 0, 2); return $x"), "Dog");
}

#[test]
fn splice_at_a_place_no_number_spells_gives_any_of_the_values() {
    assert_eq!(returns("my @s = splice(@l, $in, 1); return @s"), "ArrayRef[Numeric|Cart|Dog]");
}

/// What `delete` and `pop` take out of a slot is what it held before them.
#[test]
fn a_value_taken_out_of_a_container_is_what_it_held() {
    assert_eq!(returns("my $x = delete $h{a}; return $x"), "Cart");
    assert_eq!(returns("my ($x, $y) = delete @h{qw(a b)}; return $y"), "Dog");
    assert_eq!(returns("my $r = { l => [Cart->new, Dog->new] }; my $x = pop @{ $r->{l} }; return $x"), "Dog");
    assert_eq!(returns("my $r = { l => [Cart->new, Dog->new] }; my $x = delete $r->{l}[0]; return $x"), "Cart");
}
