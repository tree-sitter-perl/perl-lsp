// scalar-util: Scalar::Util's `reftype` and `blessed` report what a
// reference is. Their result is a tag naming the operand, so
// `blessed($x) eq 'Foo'`, `my $t = reftype $x; ... if $t eq 'HASH'` and
// `return unless blessed $x` guard `$x` (docs/adr/flow-narrowing.md).
// Core fires an entry only where the file imported the name from `module`
// (renames included) or called it fully qualified; `ref` is a builtin and
// stays in core.

fn id() { "scalar-util" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn ref_tag_functions() {
    [
        #{ "module": "Scalar::Util", name: "reftype", tag: "RefType" },
        #{ "module": "Scalar::Util", name: "blessed", tag: "Blessed" },
    ]
}

// `looks_like_number($x)` is true of a number, of text that reads as one,
// and of an object that overloads one.
fn number_tests() {
    [#{ "module": "Scalar::Util", name: "looks_like_number" }]
}

// Scalar::Util's one-argument functions are written in C, so no Perl source
// states their prototype. `blessed $x && $x->isa('Foo')` is `blessed($x) && …`.
fn stubs() {
    [`
        package Scalar::Util;
        sub blessed($);
        sub isdual($);
        sub isvstring($);
        sub isweak($);
        sub looks_like_number($);
        sub openhandle($);
        sub readonly($);
        sub refaddr($);
        sub reftype($);
        sub tainted($);
        sub unweaken($);
        sub weaken($);
    `]
}
