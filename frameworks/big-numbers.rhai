// big-numbers: Math::BigInt, Math::BigFloat and Math::BigRat change the number
// they are called on and give it back, so `$x->copy->bmul(2)->badd(1)` is a
// number of `$x`'s class. The source says so only past `objectify`, `round`
// and every write to the object's slots, which lead back into the same
// methods; working that out took most of a check of these modules.
//
// TODO(which-object-comes-back): core should tell that a method gives back the
// object it was called on, and then this plugin goes. Left out until then: with
// `upgrade` or `downgrade` set (`use bignum`), some of these give back a number
// of the other class.

fn id() { "big-numbers" }

fn api() { 2 }
fn language() { "perl" }

// `overrides()` answers by class and method, so triggers are irrelevant.
fn triggers() { [] }

fn overrides() {
    // A class name is a way to call each of them too: `Math::BigInt->bnan`,
    // `Math::BigInt->badd(1, 2)`.
    let number = "(ref($_[0]) ? $_[0] : $_[0]->new)";
    let out = [];
    for class in ["Math::BigInt", "Math::BigFloat", "Math::BigRat"] {
        for verb in ["round", "bround", "bfround", "fround", "bfloor", "bceil", "bint",
                     "bneg", "babs", "bsgn", "bnorm", "bnot", "binc", "bdec",
                     "badd", "bsub", "bmul", "bmuladd", "bmod", "btmod", "bmodinv", "bmodpow",
                     "bpow", "blog", "bexp", "bsqrt", "broot", "bnok",
                     "bsin", "bcos", "batan", "batan2",
                     "bfac", "bdfac", "btfac", "bmfac", "bdigitsum",
                     "blsft", "brsft", "band", "bior", "bxor",
                     "bzero", "bone", "binf", "bnan"] {
            out += returns(class, verb, number, verb + " gives back the number it is called on");
        }
        // A new number: a constructor's answer, of the same class.
        out += returns(class, "copy", number, "copy is a number of the same class");
        // `my ($quotient, $rest) = $x->bdiv($y)`
        for verb in ["bdiv", "btdiv"] {
            out += returns(class, verb, "return wantarray ? (" + number + ", " + number + ") : " + number,
                           verb + " gives the quotient and the rest in list context, the quotient in scalar");
        }
    }
    out
}

fn returns(class, name, code, reason) {
    #{ target: #{ Method: #{ class: class, name: name } }, returns: code, reason: reason }
}
