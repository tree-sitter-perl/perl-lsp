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

# Every function, constant and static that test code declares, with its lines.
my @items;
open my $ls, '-|', qw(git ls-files -- *.rs) or die "git ls-files: $!";
while (my $path = <$ls>) {
    chomp $path;
    open my $in, '<', $path or next;
    my @lines = <$in>;
    my $in_tests = $path =~ /test/;
    my $attrs    = '';
    for my $i (0 .. $#lines) {
        local $_ = $lines[$i];
        if (/^\s*#\[/) { $attrs .= $_; next }
        next if /^\s*(?:\/\/.*)?$/;
        $in_tests ||= $attrs =~ /cfg\(.*\btest\b/ && /\bmod \w+ \{/;
        if (/^(\s*)(pub\S*\s+(?:\(.*?\)\s*)?)?(?:async |const |unsafe )*(fn|const|static) (\w+)/) {
            my ($indent, $pub, $kind, $name) = ($1, $2, $3, $4);
            my $end  = $i;
            my $rest = $+[4];
            my $last = $kind eq 'fn' ? qr/^$indent\}/ : qr/;\s*$/;
            $end++ while $lines[$end] !~ $last && $end < $#lines && !($kind eq 'fn' && $end == $i && /\}\s*$/);
            # What the declaring line holds past the name, then the lines after it.
            my $body = join '', substr($_, $rest), @lines[$i + 1 .. $end];
            push @items, {
                path => $path, name => $name, from => $i + 1, to => $end + 1,
                test   => scalar($attrs =~ /#\[(?:\w+::)*test\b/),
                # A private item of a `mod.rs` is in scope in its child modules.
                shared => scalar($indent eq '' && ($pub || $path =~ m{/mod\.rs$})),
                body   => $body,
            } if $in_tests || $attrs =~ /cfg\(.*\btest\b/;
        }
        $attrs = '';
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
