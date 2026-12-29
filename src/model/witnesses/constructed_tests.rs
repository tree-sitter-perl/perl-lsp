//! What an object remembers where nobody wrote its constructor: a core
//! `class`'s, a `has` framework's (`docs/adr/object-insides.md` §A
//! constructor nobody wrote).

use super::slot_writes_tests::returned;

const CORE: &str = "use v5.38; use experimental 'class';\nclass Cart { }\nclass Hat { }\n";
const MOO: &str = r#"package Cart; sub new { my ($c) = @_; return bless {}, $c }
package Hat; sub new { my ($c) = @_; return bless {}, $c }
"#;

/// Two objects of one class each hold what they were made with.
#[test]
fn a_param_field_holds_what_new_was_passed() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param; method open {{ return $x }} method again {{ return $self->open }} method me {{ return $self }} }}
package main;
sub q_one {{ return Box->new(x => Cart->new)->open }}
sub q_other {{ my $b = Box->new(x => Hat->new); return $b->open }}
sub q_again {{ return Box->new(x => Cart->new)->again }}
sub q_me {{ return Box->new(x => Cart->new)->me->open }}
sub q_made {{ my ($c) = @_; return Box->new(x => $c) }}
sub q_handed {{ return q_made(Hat->new)->open }}
sub q_boxed {{ return Box->new(x => Box->new(x => Cart->new))->open->open }}
"#
    );
    assert_eq!(
        returned(&src, ["q_one", "q_other", "q_again", "q_me", "q_handed", "q_boxed"]),
        ["Cart", "Hat", "Cart", "Cart", "Hat", "Cart"]
    );
}

/// `:param(name)` is the name `new` takes, and no longer the field's own.
#[test]
fn a_param_field_may_be_passed_under_another_name() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param(cart) = Hat->new; method open {{ return $x }} }}
package main;
sub q_named {{ return Box->new(cart => Cart->new)->open }}
sub q_own {{ return Box->new(x => Cart->new)->open }}
"#
    );
    assert_eq!(returned(&src, ["q_named", "q_own"]), ["Cart", "Hat"]);
}

/// `=` stands in for an argument left out, `//=` for `undef` too, `||=` for
/// anything false. A slot that holds `undef` still shows what else the class
/// puts there.
#[test]
fn a_default_stands_in_for_the_arguments_its_operator_says() {
    let src = format!(
        r#"{CORE}class Box {{
  field $a :param = Hat->new; field $u :param //= Hat->new; field $f :param ||= Hat->new;
  method a {{ return $a }} method u {{ return $u }} method f {{ return $f }}
}}
package main;
sub q_a_out {{ return Box->new->a }}
sub q_a_in {{ return Box->new(a => Cart->new)->a }}
sub q_a_undef {{ return Box->new(a => undef)->a }}
sub q_u_out {{ return Box->new->u }}
sub q_u_in {{ return Box->new(u => Cart->new)->u }}
sub q_u_undef {{ return Box->new(u => undef)->u }}
sub q_f_out {{ return Box->new->f }}
sub q_f_in {{ return Box->new(f => Cart->new)->f }}
sub q_f_undef {{ return Box->new(f => undef)->f }}
"#
    );
    assert_eq!(returned(&src, ["q_a_out", "q_a_in", "q_a_undef"]), ["Hat", "Cart", "Maybe<Hat>"]);
    assert_eq!(returned(&src, ["q_u_out", "q_u_in", "q_u_undef"]), ["Hat", "Cart", "Hat"]);
    assert_eq!(returned(&src, ["q_f_out", "q_f_in", "q_f_undef"]), ["Hat", "Cart", "Hat"]);
}

/// The accessor `:reader` makes reads the field, and so does code that runs
/// as the object is made.
#[test]
fn a_reader_and_another_field_see_what_was_passed() {
    let src = format!(
        r#"{CORE}class Box {{
  field $x :param :reader; field $y :param :reader(why); field $copy = $x; field $late; ADJUST {{ $late = $x }}
  method copy {{ return $copy }} method late {{ return $late }}
}}
package main;
sub q_x {{ return Box->new(x => Cart->new, y => Hat->new)->x }}
sub q_why {{ return Box->new(x => Cart->new, y => Hat->new)->why }}
sub q_copy {{ return Box->new(x => Cart->new, y => Hat->new)->copy }}
sub q_late {{ return Box->new(x => Cart->new, y => Hat->new)->late }}
"#
    );
    assert_eq!(returned(&src, ["q_x", "q_why", "q_copy", "q_late"]), ["Cart", "Hat", "Cart", "Cart|…"]);
}

/// A `:writer` may be called by whoever holds the object.
#[test]
fn a_field_with_a_writer_holds_what_was_passed_or_written() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param :reader :writer; field $y :param :reader :writer; }}
package main;
sub q_x {{ return Box->new(x => Cart->new, y => Cart->new)->x }}
sub q_y {{ my $b = Box->new(x => Cart->new, y => Cart->new); $b->set_y(Hat->new); return $b->y }}
"#
    );
    assert_eq!(returned(&src, ["q_x", "q_y"]), ["Cart|…", "Cart|Hat|…"]);
}

/// A child's object holds its parent's fields and its own, a name both have
/// apart.
#[test]
fn a_child_class_fills_its_parents_fields_too() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param; method open {{ return $x }} }}
class Kid :isa(Box) {{ field $k :param; field $x = Hat->new; method k {{ return $k }} method own {{ return $x }} method also {{ return $self->open }} }}
package main;
sub q_open_it {{ return Kid->new(x => Cart->new, k => Hat->new)->open }}
sub q_k {{ return Kid->new(x => Cart->new, k => Hat->new)->k }}
sub q_own {{ return Kid->new(x => Cart->new, k => Hat->new)->own }}
sub q_also {{ return Kid->new(x => Cart->new, k => Hat->new)->also }}
"#
    );
    assert_eq!(returned(&src, ["q_open_it", "q_k", "q_own", "q_also"]), ["Cart", "Hat", "Hat", "Cart"]);
}

/// A field a method replaces holds what any object of the class may.
#[test]
fn a_field_a_method_replaces_is_the_classes() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param; method open {{ return $x }} method swap {{ $x = Hat->new }} }}
package main;
sub q_open_it {{ return Box->new(x => Cart->new)->open }}
"#
    );
    assert_eq!(returned(&src, ["q_open_it"]), ["Hat|…"]);
}

/// A list of objects gives each its own, taken by place or by `shift`; what
/// `map` makes of a list may be any of them.
#[test]
fn objects_in_a_list_keep_what_they_hold() {
    let src = format!(
        r#"{CORE}class Box {{ field $x :param; method open {{ return $x }} }}
package main;
sub q_taken {{ my @l = (Box->new(x => Cart->new), Box->new(x => Hat->new)); my $b = shift @l; return $b->open }}
sub q_left {{ my @l = (Box->new(x => Cart->new), Box->new(x => Hat->new)); shift @l; return $l[0]->open }}
sub q_mapped {{ my @l = map {{ Box->new(x => $_) }} (Cart->new, Cart->new); return $l[0]->open }}
"#
    );
    assert_eq!(returned(&src, ["q_taken", "q_left", "q_mapped"]), ["Cart", "Hat", "Cart"]);
}

/// Moo's `has`: the accessor, the slot read by hand, and a method that calls
/// the accessor.
#[test]
fn a_moo_attribute_holds_what_new_was_passed() {
    let src = format!(
        r#"{MOO}package Box; use Moo;
has thing => (is => 'ro');
has key => (is => 'ro', init_arg => 'cart');
has hidden => (is => 'ro', init_arg => undef, default => sub {{ Hat->new }});
sub open_it {{ my $self = shift; return $self->thing }}
sub direct {{ my ($self) = @_; return $self->{{thing}} }}
package main;
sub q_one {{ return Box->new(thing => Cart->new)->thing }}
sub q_other {{ return Box->new(thing => Hat->new)->thing }}
sub q_hashref {{ return Box->new({{ thing => Cart->new }})->thing }}
sub q_by_method {{ return Box->new(thing => Cart->new)->open_it }}
sub q_by_hand {{ return Box->new(thing => Cart->new)->direct }}
sub q_key {{ return Box->new(cart => Cart->new)->key }}
sub q_hidden {{ return Box->new(hidden => Cart->new)->hidden }}
"#
    );
    assert_eq!(
        returned(&src, ["q_one", "q_other", "q_hashref", "q_by_method", "q_by_hand", "q_key", "q_hidden"]),
        ["Cart", "Hat", "Cart", "Cart", "Cart", "Cart", "Hat"]
    );
}

/// What fills an attribute `new` is not passed: `default`, a value or a
/// callable that may read the object, and a builder, a child's where the
/// child writes one.
#[test]
fn a_moo_attribute_left_out_holds_its_default() {
    let src = format!(
        r#"{MOO}package Box; use Moo;
has thing => (is => 'ro');
has made => (is => 'ro', default => sub {{ Cart->new }});
has from => (is => 'ro', default => sub {{ my ($self) = @_; $self->thing }});
has lazy => (is => 'lazy');
has named => (is => 'ro', builder => '_mk');
has short => (is => 'ro', builder => 1);
sub _build_lazy {{ return Cart->new }}
sub _mk {{ return Cart->new }}
sub _build_short {{ return Hat->new }}
package Kid; use Moo; extends 'Box';
sub _build_lazy {{ return Hat->new }}
sub _mk {{ return Hat->new }}
package main;
sub q_named {{ return Box->new->named }}
sub q_named_by_kid {{ return Kid->new->named }}
sub q_named_given {{ return Box->new(named => Hat->new)->named }}
sub q_short {{ return Box->new->short }}
sub q_made {{ return Box->new->made }}
sub q_given {{ return Box->new(made => Hat->new)->made }}
sub q_from {{ return Box->new(thing => Cart->new)->from }}
sub q_built {{ return Box->new->lazy }}
sub q_built_by_kid {{ return Kid->new->lazy }}
"#
    );
    assert_eq!(returned(&src, ["q_made", "q_given", "q_from", "q_built", "q_built_by_kid"]), ["Cart", "Hat", "Cart", "Cart", "Hat"]);
    assert_eq!(returned(&src, ["q_named", "q_named_by_kid", "q_named_given", "q_short"]), ["Cart", "Hat", "Hat", "Hat"]);
}

/// Only a default that looks at the object is handed what it holds so far:
/// that is a copy of every slot filled before it, and a class may have
/// hundreds of defaults.
#[test]
fn a_default_that_never_reads_the_object_is_not_handed_it() {
    let src = format!(
        r#"{MOO}package Box; use Moo;
has given => (is => 'ro');
has one => (is => 'ro', default => sub {{ Cart->new }});
has two => (is => 'ro', default => sub {{ Hat->new }});
has three => (is => 'ro', default => 'three');
has from => (is => 'ro', default => sub {{ my ($self) = @_; $self->given }});
package main;
sub q_from {{ return Box->new(given => Cart->new)->from }}
"#
    );
    let (types, handed) = crate::util::ghost_stats::counted("object.asked_by_default", || returned(&src, ["q_from"]));
    assert_eq!((types, handed), (["Cart"].map(String::from), 1));
}

/// An attribute the object may hold something else in says nothing of what
/// it was passed: one that is written (`rw`), changed on its way in
/// (`coerce`, `BUILDARGS`), or replaced by a method.
#[test]
fn a_moo_attribute_whose_value_is_not_the_one_passed_forgets_what_it_was_passed() {
    let src = format!(
        r#"{MOO}package Box; use Moo;
has coerced => (is => 'ro', coerce => sub {{ Hat->new }});
has replaced => (is => 'ro');
sub wipe {{ my ($self) = @_; $self->{{replaced}} = Hat->new }}
package Args; use Moo;
has thing => (is => 'ro');
around BUILDARGS => sub {{ my ($orig, $class, @args) = @_; return $class->$orig(thing => Hat->new) }};
package main;
sub q_coerced {{ return Box->new(coerced => Cart->new)->coerced }}
sub q_replaced {{ return Box->new(replaced => Cart->new)->replaced }}
sub q_args {{ return Args->new(thing => Cart->new)->thing }}
"#
    );
    assert_eq!(returned(&src, ["q_coerced", "q_replaced", "q_args"]), ["unknown", "Hat|…", "unknown"]);
}

/// An attribute with a method that changes it holds what `new` was passed, or
/// what its class says of it (a call of that method, the default), or
/// anything: any holder of the object may call it.
#[test]
fn a_moo_attribute_with_a_setter_holds_what_it_was_passed_or_set_to() {
    let src = format!(
        r#"{MOO}package Box; use Moo;
has rw => (is => 'rw', default => sub {{ Hat->new }});
has set => (is => 'rw');
has priv => (is => 'rwp');
has written => (is => 'ro', writer => 'put');
has cleared => (is => 'ro', clearer => 1);
has none => (is => 'rw');
sub wear {{ my ($self) = @_; $self->_set_priv(Hat->new) }}
package main;
sub q_in {{ return Box->new(rw => Cart->new)->rw }}
sub q_out {{ return Box->new->rw }}
sub q_slot {{ return Box->new(rw => Cart->new)->{{rw}} }}
sub q_set {{ my $b = Box->new(set => Cart->new); $b->set(Hat->new); return $b->set }}
sub q_priv {{ return Box->new(priv => Cart->new)->priv }}
sub q_written {{ my $b = Box->new(written => Cart->new); $b->put(Hat->new); return $b->written }}
sub q_cleared {{ return Box->new(cleared => Cart->new)->cleared }}
sub q_none {{ return Box->new(none => undef)->none }}
"#
    );
    assert_eq!(returned(&src, ["q_in", "q_out", "q_slot"]), ["Cart|Hat|…", "Hat|…", "Cart|Hat|…"]);
    assert_eq!(returned(&src, ["q_set", "q_priv", "q_written"]), ["Cart|Hat|…"; 3]);
    assert_eq!(returned(&src, ["q_cleared", "q_none"]), ["Cart|…", "unknown"]);
}

/// A Mojo::Base attribute, which every object may set, its child's too.
#[test]
fn a_mojo_attribute_holds_what_new_was_passed_or_a_setter_stored() {
    let src = format!(
        r#"{MOO}package App; use Mojo::Base -base;
has 'item'; has made => sub {{ Hat->new }}; has parent => undef;
package Kid; use Mojo::Base 'App'; has 'own';
package main;
sub q_in {{ return App->new(made => Cart->new)->made }}
sub q_out {{ return App->new->made }}
sub q_hash {{ return App->new({{ made => Cart->new }})->made }}
sub q_kid {{ return Kid->new(made => Cart->new)->made }}
sub q_own {{ return Kid->new(own => Cart->new)->own }}
sub q_set {{ my $a = App->new(item => Cart->new); $a->item(Hat->new); return $a->item }}
sub q_undef {{ return App->new(parent => undef)->parent }}
"#
    );
    assert_eq!(returned(&src, ["q_in", "q_out", "q_hash", "q_kid", "q_own"]), ["Cart|Hat|…", "Hat|…", "Cart|Hat|…", "Cart|Hat|…", "Cart|…"]);
    assert_eq!(returned(&src, ["q_set", "q_undef"]), ["Cart|Hat|…", "unknown"]);
}

/// A child's attribute, its parent's, and one a role gives; Moose the same.
#[test]
fn a_moo_child_holds_its_parents_attributes() {
    let src = format!(
        r#"{MOO}package Lid; use Moo::Role; has lid => (is => 'ro');
package Box; use Moo; with 'Lid'; has thing => (is => 'ro');
package Kid; use Moo; extends 'Box'; has own => (is => 'ro');
package Loud; use Moose; has thing => (is => 'ro');
package main;
sub q_parents {{ return Kid->new(thing => Cart->new, own => Hat->new)->thing }}
sub q_own {{ return Kid->new(thing => Cart->new, own => Hat->new)->own }}
sub q_roles {{ return Box->new(lid => Cart->new)->lid }}
sub q_moose {{ return Loud->new(thing => Cart->new)->thing }}
"#
    );
    assert_eq!(returned(&src, ["q_parents", "q_own", "q_roles", "q_moose"]), ["Cart", "Hat", "Cart", "Cart"]);
}

/// A class that writes `new` is made by that one.
#[test]
fn a_constructor_the_class_writes_is_the_one_read() {
    let src = format!(
        r#"{MOO}package Box; use Moo; has thing => (is => 'ro');
sub new {{ my ($class, %args) = @_; return bless {{ thing => Hat->new }}, $class }}
package main;
sub q_thing {{ return Box->new(thing => Cart->new)->thing }}
"#
    );
    assert_eq!(returned(&src, ["q_thing"]), ["Hat|…"]);
}
