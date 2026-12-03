#!/usr/bin/env perl
# Writes the generated cases of the shape stress corpus into lib/: the ones
# whose size is the point (a chain is as long as its source).
use strict;
use warnings;
my $lib = shift // 'lib';
sub emit { my ($name, $body) = @_; open my $fh, '>', "$lib/$name.pm" or die $!; print $fh "package $name;\nsub new { bless {}, shift }\n$body\n1;\n"; close $fh }

# A chain of N subs, each holding the next one's answer under FAN keys.
sub chain {
    my ($n, $fan, $last) = @_;
    my $out = '';
    for my $i (0 .. $n - 1) {
        my $next = $i + 1;
        my $hold = join ', ', map { "k$_ => \$self->f$next" } 1 .. $fan;
        $out .= "sub f$i { my \$self = shift; return { $hold } }\n";
    }
    return $out . "sub f$n { my \$self = shift; return $last }\n";
}
emit('Chain2', chain(320, 2, '{ end => 1 }'));
emit('Chain3', chain(320, 3, '{ end => 1 }'));
# The same chains closing on their own first link.
emit('ChainRing2', chain(320, 2, '{ end => 1, back => $self->f0 }'));
emit('ChainRing3', chain(320, 3, '{ end => 1, back => $self->f0 }'));

# A chain of literals in one sub.
{
    my $body = "sub lit { my \$self = shift;\n    my \$v0 = { end => 1 };\n";
    $body .= "    my \$v$_ = { a => \$v@{[$_ - 1]}, b => \$v@{[$_ - 1]}, c => [ \$v@{[$_ - 1]}, \$v@{[$_ - 1]} ] };\n" for 1 .. 320;
    emit('ChainLit', $body . "    return \$v320;\n}\n");
}

# A chain grown by key writes.
{
    my $body = "sub written { my \$self = shift;\n    my \$h = {};\n";
    $body .= "    \$h->" . join('', map { "{k$_}" } 1 .. $_) . " = $_;\n" for 1 .. 60;
    emit('ChainWrite', $body . "    return \$h;\n}\n");
}

# A wide diamond: W subs all holding the same W subs below them, D deep.
{
    my ($w, $d) = (12, 24);
    my $out = '';
    for my $l (0 .. $d - 1) {
        for my $i (0 .. $w - 1) {
            my $hold = join ', ', map { "k$_ => \$self->d@{[$l + 1]}_$_" } 0 .. $w - 1;
            $out .= "sub d${l}_$i { my \$self = shift; return { $hold } }\n";
        }
    }
    $out .= "sub d${d}_$_ { my \$self = shift; return { leaf => $_ } }\n" for 0 .. $w - 1;
    emit('Diamond', $out);
}

# N subs in a ring, each holding the next two.
for my $n (2, 3, 60) {
    my $out = '';
    for my $i (0 .. $n - 1) {
        my ($a, $b) = (($i + 1) % $n, ($i + 2) % $n);
        $out .= "sub r$i { my \$self = shift; return { id => $i, a => \$self->r$a, b => \$self->r$b } }\n";
    }
    emit("Ring$n", $out);
}

# A ring whose subs are all alike: one shape, however many subs spell it.
{
    my $n = 40;
    my $out = '';
    $out .= "sub s$_ { my \$self = shift; return { next => \$self->s@{[($_ + 1) % $n]}, v => 1 } }\n" for 0 .. $n - 1;
    emit('RingAlike', $out);
}

# Many unlike recursions in one union.
{
    my $n = 24;
    my $out = '';
    $out .= "sub u$_ { my \$self = shift; return { tag$_ => 1, next => \$self->u$_ } if \$self->{m}; return { tag$_ => 0 } }\n" for 0 .. $n - 1;
    $out .= "sub any { my \$self = shift;\n" . join('', map { "    return \$self->u$_ if \$self->{$_};\n" } 0 .. $n - 1) . "    return undef;\n}\n";
    $out .= "sub seqs { my \$self = shift;\n" . join('', map { "    return [ $_, \$self->seqs ] if \$self->{$_};\n" } 0 .. $n - 1) . "    return [];\n}\n";
    emit('ManyUnions', $out);
}
