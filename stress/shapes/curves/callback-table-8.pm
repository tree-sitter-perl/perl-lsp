package CallbackTable; use strict;
sub table { my ($self) = @_; my $cmd = {};
  $cmd->{c0} = { help => "c0", run => sub { my @a = @_; print $cmd->{c0}{help} if !@a; return 1 } };
  $cmd->{c1} = { help => "c1", run => sub { my @a = @_; print $cmd->{c1}{help} if !@a; return 1 } };
  $cmd->{c2} = { help => "c2", run => sub { my @a = @_; print $cmd->{c2}{help} if !@a; return 1 } };
  $cmd->{c3} = { help => "c3", run => sub { my @a = @_; print $cmd->{c3}{help} if !@a; return 1 } };
  $cmd->{c4} = { help => "c4", run => sub { my @a = @_; print $cmd->{c4}{help} if !@a; return 1 } };
  $cmd->{c5} = { help => "c5", run => sub { my @a = @_; print $cmd->{c5}{help} if !@a; return 1 } };
  $cmd->{c6} = { help => "c6", run => sub { my @a = @_; print $cmd->{c6}{help} if !@a; return 1 } };
  $cmd->{c7} = { help => "c7", run => sub { my @a = @_; print $cmd->{c7}{help} if !@a; return 1 } };
  return $cmd }
1;
