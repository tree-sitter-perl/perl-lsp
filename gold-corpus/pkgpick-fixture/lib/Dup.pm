package Dup;
use Exporter 'import';
our @EXPORT_OK = ('f');
sub f { my ($real) = @_; return 1 }
sub m { my ($class, $real) = @_; return 1 }
1;
