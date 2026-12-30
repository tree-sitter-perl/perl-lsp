package Exp::Private;
sub run { my ($priv) = @_; return 1 }

package Exp;
use Exporter 'import';
our @EXPORT_OK = qw(run);
sub run { my ($pub_a, $pub_b) = @_; return { ok => 1 } }
1;
