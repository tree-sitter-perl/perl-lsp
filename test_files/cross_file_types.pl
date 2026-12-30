#!/usr/bin/perl
use strict;
use warnings;
use TestExporter qw(get_config make_items make_chain hire);

# Cross-file return type: get_config returns HashRef
my $cfg = get_config();
$cfg->{host};

# Cross-file hash key completion: $cfg->{} should complete with host, port, name
$cfg->{};

# Cross-file return type: make_items returns ArrayRef
my $items = make_items();

# Label pieces that name a declaration link to it: a back-reference to the
# recursion make_chain returns, and a class.
my $chain = make_chain(3);
my $hired = hire();

1;
