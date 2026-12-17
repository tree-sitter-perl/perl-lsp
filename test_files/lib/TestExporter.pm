package TestExporter;
use strict;
use warnings;
use Exporter 'import';
use BaseWorker;
our @EXPORT_OK = qw(get_config make_items build_widget make_chain hire);

sub get_config {
    return { host => "localhost", port => 5432, name => "mydb" };
}

sub make_items {
    return ["apple", "banana", "cherry"];
}

sub build_widget {
    return bless { width => 100, height => 50 }, 'Widget';
}

sub make_chain {
    my ($n) = @_;
    return [] unless $n;
    return [1, make_chain($n - 1)];
}

sub hire {
    return BaseWorker->new(name => 'x');
}

1;
