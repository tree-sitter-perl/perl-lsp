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

/// Writes that can reach the slot `row` of `$s` without saying, by name and
/// value, what they leave there.
const UNTOLD_WRITES: [&str; 11] = [
    "for my $k (keys %$s) { $s->{$k} = Hat->new }",
    "$s->{lc 'ROW'} = Hat->new;",
    "delete $s->{row};",
    "undef $s->{row};",
    "%$s = ();",
    "%$s = (row => Hat->new);",
    "@$s{qw(row)} = (Hat->new);",
    "my $u = Hat->new; ($s->{row}) = ($u);",
    "$_ = Hat->new for values %$s;",
    "my $p = \\$s->{row}; $$p = Hat->new;",
    "swap($s->{row});",
];

/// Each of `UNTOLD_WRITES` in `rest`, with `made_of` in the braces: a file
/// for each, since a write to a slot's name counts for its whole file. How an
/// object is made does not say which writes reach it, so one made of an
/// argument by name is asked of one write that names the slot and one that
/// does not.
fn assert_each_opens_the_slot(rest: impl Fn(&str, &str) -> String) {
    let whole = UNTOLD_WRITES.map(|write| ("@_", "Rest->new(row => Cart->new)->{row}", write));
    let by_name = [UNTOLD_WRITES[0], UNTOLD_WRITES[2]].map(|write| ("row => $_[0]", "Rest->new(Cart->new)->{row}", write));
    for (made_of, call, write) in whole.into_iter().chain(by_name) {
        for apart in [false, true] {
            assert_eq!(row_of(&rest(made_of, write), call, apart), "Cart|…", "{made_of}, apart {apart}: {write}");
        }
    }
}

/// A slot stands as it was brought only where every write that can reach it
/// is told by name and value (Lean `MadeOf.lean`): any other write leaves it
/// open.
#[test]
fn a_constructor_that_does_not_say_what_it_leaves_opens_the_slot() {
    assert_each_opens_the_slot(|made_of, write| {
        format!("my $c = shift; my $s = bless {{ {made_of} }}, $c; {write} return $s }} sub swap {{ $_[0] = Hat->new; return")
    });
}

/// The same for a write a method makes.
#[test]
fn a_method_that_does_not_say_what_it_leaves_opens_the_slot() {
    assert_each_opens_the_slot(|made_of, write| {
        format!("my $c = shift; return bless {{ {made_of} }}, $c }} sub swap {{ $_[0] = Hat->new; return }} sub fill {{ my ($s) = @_; {write} return")
    });
}

/// What the object holds is not opened by code that only reads it, or that
/// writes some other hash.
#[test]
fn code_that_writes_no_slot_leaves_the_object_as_it_was_made() {
    let reads = "my ($s, %a) = @_; my $h = {}; $h->{$_} = 1 for keys %$s; $a{$_} = $s->{$_} for keys %$s; see($s->{row}); return $h } sub see { return $_[0]";
    for apart in [false, true] {
        let new = format!("my $c = shift; my $s = bless {{ @_ }}, $c; return $s }} sub all {{ {reads}");
        assert_eq!(row_of(&new, "Rest->new(row => Cart->new)->{row}", apart), "Cart");
    }
}

/// A child's method runs on the object too, whichever file it is in.
#[test]
fn a_child_that_writes_slots_it_does_not_name_opens_them() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let rest = format!("{THINGS}package Rest;\nsub new {{ my $c = shift; return bless {{ @_ }}, $c }}\n1;\n");
    idx.insert_workspace_for_test("/w/Rest.pm".into(), super::called_on_tests::build("/w/Rest.pm", &rest));
    for (kid, body) in [("Fills", "my ($s) = @_; $s->{$_} = Hat->new for keys %$s; return"), ("Drops", "my ($s) = @_; delete $s->{row}; return"), ("Reads", "my ($s) = @_; return $s->{row}")] {
        let src = format!("package {kid};\nuse parent 'Rest';\nsub run {{ {body} }}\n1;\n");
        idx.insert_workspace_for_test(format!("/w/{kid}.pm").into(), super::called_on_tests::build(&format!("/w/{kid}.pm"), &src));
    }
    let row = |class: &str| super::called_on_tests::asked(&idx, &format!("{class}->new(row => Cart->new)->{{row}}"));
    assert_eq!([row("Rest"), row("Reads"), row("Fills"), row("Drops")], ["Cart", "Cart", "Cart|…", "Cart|…"]);
}

/// A second file that goes on with the class runs on the object as well.
#[test]
fn a_class_gone_on_with_in_another_file_opens_the_slots_it_writes() {
    for (body, row) in [
        ("$s->{$_} = Hat->new for keys %$s; return", "Cart|…"),
        ("delete $s->{row}; return", "Cart|…"),
        ("return $s->{row}", "Cart"),
    ] {
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        let rest = format!("{THINGS}package Rest;\nsub new {{ my $c = shift; return bless {{ @_ }}, $c }}\n1;\n");
        idx.insert_workspace_for_test("/w/Rest.pm".into(), super::called_on_tests::build("/w/Rest.pm", &rest));
        let more = format!("package Rest;\nsub more {{ my ($s) = @_; {body} }}\n1;\n");
        idx.insert_workspace_for_test("/w/More.pm".into(), super::called_on_tests::build("/w/More.pm", &more));
        assert_eq!(super::called_on_tests::asked(&idx, "Rest->new(row => Cart->new)->{row}"), row, "{body}");
    }
}

/// `|=` gives a number where either side is one, and works on the characters
/// of two strings. What a caller passes is waited for, so it says neither,
/// and may be an object that overloads it.
#[test]
fn a_bitwise_write_to_an_argument_is_no_number_by_itself() {
    let bits = "package Bits;\nsub both { my ($c, $x, $y) = @_; $x |= $y; return $x }\nsub mask { my ($c, $x) = @_; $x |= 4; return $x }\n";
    for apart in [false, true] {
        assert_eq!(made(bits, "Bits->both('ab', 'cd')", apart), "Numeric|String|…");
        assert_eq!(made(bits, "Bits->mask(2)", apart), "Numeric|…");
    }
}
