#!/usr/bin/env perl
# Refresh vendored/syntax/: the core POD sections keyword hover shows when
# the running perl ships no pods (Debian and Ubuntu keep them in the
# separate `perl-doc` package). Reads the topics from
# queries/perl/syntax-docs.json and copies each section, heading line
# included, out of THIS perl's pods, so run it under the perl to pin:
#
#   perl scripts/vendor-syntax-pods.pl
#
# A section runs to the next heading of its level or higher, or `=cut`:
# the same cut `build::pod::extract_heading_section` makes when it reads it.
use strict;
use warnings;
use Config;
use JSON::PP ();
use File::Basename qw(dirname);

my $root = dirname(dirname(__FILE__));
my $topics = do {
    open my $fh, '<', "$root/queries/perl/syntax-docs.json" or die "syntax-docs.json: $!";
    local $/;
    JSON::PP->new->decode(<$fh>);
};

my ($pod_dir) = grep { -d } map { "$Config{privlibexp}/$_" } qw(pods pod);
die "this perl ships no pods under $Config{privlibexp}\n" unless $pod_dir;

# page => [heading, ...], in the order each page lists its sections.
my %headings;
push @{ $headings{ $_->[0] } }, $_->[1] for values %$topics;

my $out = "$root/vendored/syntax";
mkdir $out unless -d $out;
for my $page (sort keys %headings) {
    open my $in, '<', "$pod_dir/$page.pod" or die "$page.pod: $!";
    my @lines = <$in>;
    my %want = map { $_ => 1 } @{ $headings{$page} };
    my (@kept, $level);
    for my $line (@lines) {
        my ($l, $title) = $line =~ /^=head(\d)\s+(.*?)\s*$/;
        if (defined $level) {
            if ((defined $l && $l <= $level) || $line =~ /^=cut\b/) {
                undef $level;
            } else {
                push @kept, $line;
                next;
            }
        }
        if (defined $l && delete $want{$title}) {
            $level = $l;
            push @kept, "\n" if @kept;
            push @kept, $line;
        }
    }
    die "$page.pod has no section: " . join(', ', sort keys %want) . "\n" if %want;
    open my $fh, '>', "$out/$page.pod" or die "$out/$page.pod: $!";
    print $fh "=pod\n\n", @kept, "\n=cut\n";
}

open my $vf, '>', "$out/version" or die "$out/version: $!";
printf $vf "%vd\n", $^V;
