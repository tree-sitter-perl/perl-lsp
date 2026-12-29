//! An object made of a value that waits for the caller's arguments holds what
//! the caller passes (`registry::operand`, `docs/adr/object-insides.md`): the
//! same with the class in the asking file and in its own.

use super::called_on_tests::made;

const THINGS: &str = "package Cart;\nsub new { return bless {}, shift }\npackage Hat;\nsub new { return bless {}, shift }\n";

/// What `{row}` of the object `new` makes holds, passed a `Cart` for it.
fn row_of(new: &str, call: &str, apart: bool) -> String {
    made(&format!("{THINGS}package Rest;\nsub new {{ {new} }}\nsub row {{ return $_[0]{{row}} }}\n"), call, apart)
}

#[test]
fn an_object_made_of_the_arguments_holds_what_is_passed() {
    let call = "Rest->new(row => Cart->new)->{row}";
    for apart in [false, true] {
        assert_eq!(row_of("my $c = shift; bless { @_ }, $c", call, apart), "Cart");
        assert_eq!(row_of("my $c = shift; my %a = @_; return bless { %a }, $c", call, apart), "Cart");
        assert_eq!(row_of("my $c = shift; return bless { size => 1, @_ }, $c", call, apart), "Cart");
        // The object is handed on after it is blessed, so it may be written.
        assert_eq!(row_of("my $c = shift; my $s = { @_ }; bless $s, $c; return $s", call, apart), "Cart|…");
        assert_eq!(row_of("my $c = shift; bless { @_ }, $c", "Rest->new(row => Cart->new)->row", apart), "Cart");
    }
}

#[test]
fn an_object_made_of_a_hash_it_is_handed_holds_what_is_in_it() {
    for apart in [false, true] {
        let got = row_of("my ($c, $a) = @_; return bless $a, $c", "Rest->new({ row => Cart->new })->{row}", apart);
        assert_eq!(got, "Cart|…");
    }
}

/// What the constructor's own file says of a slot counts for one the
/// arguments bring: written beside them, or replaced by a method.
#[test]
fn what_the_file_says_of_a_slot_counts_for_one_the_arguments_bring() {
    let writes = "my ($c, %a) = @_; my $self = bless { %a }, $c; $self->{own} = Hat->new; return $self";
    for apart in [false, true] {
        assert_eq!(row_of(writes, "Rest->new(row => Cart->new)->{row}", apart), "Cart");
        assert_eq!(row_of(writes, "Rest->new(own => Cart->new)->{own}", apart), "Cart|Hat");
        let replaced = "my $c = shift; bless { @_ }, $c } sub clear { my ($self) = @_; $self->{row} = Hat->new; return";
        assert_eq!(row_of(replaced, "Rest->new(row => Cart->new)->{row}", apart), "Hat|…");
    }
}

/// A constructor that hands itself the object is solved in one system with
/// it: known in part, never lost.
#[test]
fn a_constructor_that_hands_itself_the_object_keeps_what_was_passed() {
    let new = "my $c = shift; my $s = bless { @_ }, $c; return $c->new(up => $s) if $s->{up}; return $s";
    assert_eq!(row_of(new, "Rest->new(row => Cart->new)->{row}", false), "Cart|…");
}
