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

// Scalar::Util's one-argument functions are XS, declared `PROTOTYPE: $`: no
// Perl source states it, so it is stated here. `blessed $x && $x->isa('Foo')`
// is `blessed($x) && …`.
fn prototypes() {
    [
        #{ "module": "Scalar::Util", prototype: "$", names: [
            "blessed", "isdual", "isvstring", "isweak", "looks_like_number", "openhandle",
            "readonly", "refaddr", "reftype", "tainted", "unweaken", "weaken",
        ] },
    ]
}
