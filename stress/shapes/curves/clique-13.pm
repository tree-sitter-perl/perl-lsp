# clique: methods that reassign $x from each other, every one calling all the rest.
# Grows with the number of methods: 13 here.
package Ring;
use strict;
use warnings;
sub new { my $class = shift; return bless {}, $class }
sub bnan {
  my ($x, @r) = @_;
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bzero {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub round {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub badd {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bmul {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bdiv {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bsub {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bmod {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bpow {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bsqrt {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub broot {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->bfac(@r) if $r[11];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bfac {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bnok(@r) if $r[12];
  return $x;
}
sub bnok {
  my ($x, @r) = @_;
  $x = $x->bnan(@r) if $r[0];
  $x = $x->bzero(@r) if $r[1];
  $x = $x->round(@r) if $r[2];
  $x = $x->badd(@r) if $r[3];
  $x = $x->bmul(@r) if $r[4];
  $x = $x->bdiv(@r) if $r[5];
  $x = $x->bsub(@r) if $r[6];
  $x = $x->bmod(@r) if $r[7];
  $x = $x->bpow(@r) if $r[8];
  $x = $x->bsqrt(@r) if $r[9];
  $x = $x->broot(@r) if $r[10];
  $x = $x->bfac(@r) if $r[11];
  return $x;
}
1;
