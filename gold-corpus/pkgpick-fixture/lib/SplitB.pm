package Other;
sub b_one { my ($self, $wrong) = @_; return 'x' }

package Split;
sub new { return bless {}, shift }
sub b_one { my ($self, $bb, $cc) = @_; return [1] }
1;
