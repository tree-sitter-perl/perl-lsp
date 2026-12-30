#!/usr/bin/env perl
# The tests a diff reaches: those it adds or edits, and those that use a test
# function or constant it edits, through other helpers too. Names are matched
# as text, so a shared name lists a test too many. An edited macro, struct or
# production function brings in no test.
#
#   tests-touched.pl <commit to compare the working tree with>
use strict;
use warnings;

my $from = shift // die "usage: tests-touched.pl <commit>\n";

my (%changed, $file);
open my $diff, '-|', qw(git diff --no-ext-diff --no-color -U0), $from, '--', '*.rs' or die "git diff: $!";
while (<$diff>) {
    if    (m{^\+\+\+ (?:b/)?(.*)}) { $file = $1 }
    elsif (/^\@\@ \S+ \+(\d+)(?:,(\d+))?/) {
        my ($at, $n) = ($1, $2 // 1);
        # A pure deletion sits between two lines: both border it.
        $changed{$file}{$_} = 1 for $n ? $at .. $at + $n - 1 : ($at, $at + 1);
    }
}
close $diff or die "git diff failed\n";

# Rust source with every comment, string and character blanked, lines kept:
# the tests hold Perl, whose braces and words are not ours.
sub code_only {
    my $src = shift;
    $src =~ s{
          //[^\n]*
        | /\*.*?\*/
        | \b(?:b|c)?r(\#*)".*?"\1
        | "[^"\\]*+(?:\\.[^"\\]*+)*+"
        | '(?:[^'\\\n]|\\[^\n][^'\n]*)'
    }{ $& =~ s/[^\n]/ /gr }gesx;
    return $src;
}

# Where the item whose text starts at `$at` ends: a block's own closing brace,
# or the first `;` outside every bracket.
sub item_end {
    my ($src, $at, $has_block) = @_;
    my $depth = 0;
    pos($$src) = $at;
    while ($$src =~ /([\[({])|([\])}])|;/g) {
        if    ($1) { $depth++ }
        elsif ($2) { return pos $$src if --$depth == 0 && $2 eq '}' && $has_block }
        elsif ($depth == 0) { return pos $$src }
    }
    return length $$src;
}

# Every function, constant and static that test code declares, with its lines.
my $attrs = qr/(?:\#\[(?:[^\[\]]|\[[^\[\]]*\])*\]\s*)*/;
my @items;
open my $ls, '-|', qw(git ls-files -- *.rs) or die "git ls-files: $!";
while (my $path = <$ls>) {
    chomp $path;
    open my $in, '<', $path or next;
    my $src = code_only(do { local $/; <$in> });

    my @test_mods;
    while ($src =~ /\#\[cfg\([^\]]*\btest\b[^\]]*\]\s*$attrs(?:pub\S*\s+)?mod\s+\w+\s*(?=\{)/g) {
        my $at = pos $src;
        push @test_mods, [$at, item_end(\$src, $at, 1)];
        pos($src) = $at;
    }

    my ($line, $counted) = (1, 0);
    while ($src =~ /^([ \t]*)($attrs)(pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*(fn|const|static)\s+(\w+)/mg) {
        my ($indent, $marks, $pub, $kind, $name) = ($1, $2, $3, $4, $5);
        my ($from, $at) = ($-[0], pos $src);
        my $end = item_end(\$src, $at, $kind eq 'fn');
        pos($src) = $at;
        $line += substr($src, $counted, $from - $counted) =~ tr/\n//;
        $counted = $from;
        next unless $path =~ /test/ || $marks =~ /cfg\(.*\btest\b/s
            || grep { $_->[0] <= $from && $from < $_->[1] } @test_mods;
        push @items, {
            path => $path, name => $name, from => $line,
            to     => $line + (substr($src, $from, $end - $from) =~ tr/\n//),
            test   => scalar($marks =~ /\#\[\s*(?:\w+::)*test\b/),
            # A private item of a `mod.rs` is in scope in its child modules.
            shared => scalar($indent eq '' && ($pub || $path =~ m{/mod\.rs$})),
            body   => substr($src, $at, $end - $at),
        };
    }
}

my (%listed, @queue);
for my $item (@items) {
    my $lines = $changed{ $item->{path} } or next;
    push @queue, $item if grep { $lines->{$_} } $item->{from} .. $item->{to};
}
$listed{ $_->{path}, $_->{from} } = "$_->{path}: $_->{name}" for @queue;
while (my $used = shift @queue) {
    next if $used->{test};
    for my $item (@items) {
        next if $listed{ $item->{path}, $item->{from} };
        next unless $used->{shared} || $item->{path} eq $used->{path};
        next unless $item->{body} =~ /\b$used->{name}\b/;
        $listed{ $item->{path}, $item->{from} } = "$item->{path}: $item->{name}  (uses $used->{name})";
        push @queue, $item;
    }
}
my @tests = sort map { $listed{ $_->{path}, $_->{from} } // () } grep { $_->{test} } @items;
print @tests ? map({ "$_\n" } @tests) : "none\n";
