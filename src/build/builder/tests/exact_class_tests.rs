//! Which classes a call asks: one whose object is of exactly a class asks
//! that class, one whose object may be of a child asks the children too
//! (`docs/adr/exact-classes.md`).

use super::*;

/// Two classes whose `mk` differ (`Lib` answers `'x'`, `Kid` a number),
/// a method of the parent that calls it on its own object, then `body`,
/// whose last statement is read.
fn read(body: &str) -> Vec<String> {
    let src = format!(
        "package Lib;\nsub new {{ my $c = shift; return bless {{}}, $c }}\nsub mk {{ return 'x' }}\nsub go {{ my $self = shift; return $self->mk }}\n\
         package Kid;\nour @ISA = ('Lib');\nsub mk {{ return 1 }}\npackage main;\nmy ($c, $y) = @ARGV;\n{body}\n1;\n"
    );
    let fa = build_fa(&src);
    let row = src.matches('\n').count() - 2;
    match fa.inferred_type_via_bag("$r", Point::new(row, 0)) {
        Some(InferredType::Union(arms)) => arms.iter().map(format_inferred_type).collect(),
        t => t.iter().map(format_inferred_type).collect(),
    }
}

#[test]
fn an_object_of_exactly_a_class_asks_that_class() {
    for body in [
        "my $r = Lib->new->mk;\n$r;",
        "my $r = bless({}, 'Lib')->mk;\n$r;",
        "my $o = Lib->new;\nmy $r = $o->mk;\n$r;",
        "my $class = 'Lib';\nmy $r = $class->new->mk;\n$r;",
        "if (ref($y) eq 'Lib') {\nmy $r = $y->mk;\n$r; }",
    ] {
        assert_eq!(read(body), ["'x'"], "{body}");
    }
    assert_eq!(read("my $r = Kid->new->mk;\n$r;"), ["Numeric"]);
}

#[test]
fn an_object_that_may_be_of_a_child_asks_the_children_too() {
    for body in [
        "if ($y->isa('Lib')) {\nmy $r = $y->mk;\n$r; }",
        "die unless $y->isa('Lib');\nmy $o = $c ? Lib->new : $y;\nmy $r = $o->mk;\n$r;",
    ] {
        assert_eq!(read(body), ["Numeric", "'x'"], "{body}");
    }
}

/// Neither class stands in for the other: each is asked its own.
#[test]
fn an_object_of_either_of_two_classes_asks_both() {
    for body in ["my $r = ($c ? Kid->new : Lib->new)->mk;\n$r;", "my $o = Lib->new;\n$o = Kid->new if $c;\nmy $r = $o->mk;\n$r;"] {
        assert_eq!(read(body), ["Numeric", "'x'"], "{body}");
    }
}

/// A method's calls on its own object run under what the caller's object
/// is: the parent's `go` runs the parent's `mk` on an object of exactly it.
#[test]
fn a_methods_own_calls_run_on_the_callers_object() {
    assert_eq!(read("my $r = Lib->new->go;\n$r;"), ["'x'"]);
    assert_eq!(read("my $r = Kid->new->go;\n$r;"), ["Numeric"]);
    assert_eq!(read("if ($y->isa('Lib')) {\nmy $r = $y->go;\n$r; }"), ["Numeric", "'x'"]);
}

/// A method that hands its own object back gives an object of any class that
/// runs that version of it: the parent's gives the caller's own, a child's
/// one of that child.
#[test]
fn a_returned_object_is_of_the_classes_that_run_the_method() {
    let src = "package Lib;\nsub me { my $self = shift; return $self }\nsub kid { return }\npackage Kid;\nour @ISA = ('Lib');\n\
               sub kid { my $self = shift; return $self }\npackage main;\nmy ($y) = @ARGV;\ndie unless $y->isa('Lib');\n\
               my $me = $y->me;\nmy $kid = $y->kid;\n1;\n";
    let fa = build_fa(src);
    let read = |var: &str| fa.inferred_type_via_bag(var, Point::new(11, 0)).unwrap();
    assert_eq!(read("$me").object_of(), Some(ObjectOf::or_below("Lib")), "{:?}", read("$me"));
    assert_eq!(read("$kid").defined_part().and_then(|t| t.object_of()), Some(ObjectOf::exactly("Kid")), "{:?}", read("$kid"));
}

/// Past eight classes each version is asked once. A child between the parent
/// and one with its own version, one that gets the method from a parent
/// outside the family, and one that only inherits are each heard.
#[test]
fn a_large_family_is_asked_once_per_version() {
    let mut src = String::from(
        "package Lib;\nsub mk { return 'x' }\nsub go { my $self = shift; return $self->mk }\n\
         package Kid;\nour @ISA = ('Lib');\npackage Grandkid;\nour @ISA = ('Kid');\nsub mk { return 1 }\n\
         package Mixin;\nsub mk { return [] }\npackage Mixed;\nour @ISA = ('Mixin', 'Lib');\n",
    );
    for i in 0..6 {
        src += &format!("package Plain{i};\nour @ISA = ('Lib');\n");
    }
    for call in ["mk", "go"] {
        let src = format!("{src}package main;\nmy ($y) = @ARGV;\ndie unless $y->isa('Lib');\nmy $r = $y->{call};\n$r;\n1;\n");
        let row = src.matches('\n').count() - 2;
        let answer = build_fa(&src).inferred_type_via_bag("$r", Point::new(row, 0));
        let Some(InferredType::Union(arms)) = answer else { panic!("{call}: {answer:?}") };
        let arms: Vec<String> = arms.iter().map(format_inferred_type).collect();
        assert_eq!(arms, ["ArrayRef", "Numeric", "'x'"], "{call}");
    }
}
