# CoreNumber: a method perl's own Math::BigInt does not define, asked of its
# numbers. The class's methods call each other round, one on a list nothing
# measured and then on no arguments at all, which the solver dispatches as a
# round call that counts no place.
package CoreNumber;
sub v { Math::BigInt->new(1)->foo("X") }
1;
