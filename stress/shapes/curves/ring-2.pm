# ring: N subs in a ring, each reassigning $x from the next one C times.
# Grows with C: 8 subs, 20 reassignments here.
package Ring;
use strict;
use warnings;
sub new { bless {}, shift }
sub ok { 1 }
sub m1 {
    my ($x, $y) = @_;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    $x = $x->m2($y) if $y->ok;
    return $x;
}
sub m2 {
    my ($x, $y) = @_;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    $x = $x->m3($y) if $y->ok;
    return $x;
}
sub m3 {
    my ($x, $y) = @_;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    $x = $x->m4($y) if $y->ok;
    return $x;
}
sub m4 {
    my ($x, $y) = @_;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    $x = $x->m5($y) if $y->ok;
    return $x;
}
sub m5 {
    my ($x, $y) = @_;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    $x = $x->m6($y) if $y->ok;
    return $x;
}
sub m6 {
    my ($x, $y) = @_;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    $x = $x->m7($y) if $y->ok;
    return $x;
}
sub m7 {
    my ($x, $y) = @_;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    $x = $x->m8($y) if $y->ok;
    return $x;
}
sub m8 {
    my ($x, $y) = @_;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    $x = $x->m1($y) if $y->ok;
    return $x;
}
1;
