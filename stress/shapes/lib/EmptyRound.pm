# EmptyRound: a call that comes back round to its method with no arguments,
# through a child's override that hands its own on (`deps/EmptyRoundBase.pm`).
# The solver dispatches it as a round call that counts no place.
package EmptyRound;
use EmptyRoundBase;
sub v { EmptyRoundBase->new(1)->foo("X") }
1;
