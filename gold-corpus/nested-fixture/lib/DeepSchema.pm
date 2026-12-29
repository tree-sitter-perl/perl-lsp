package DeepSchema;
use strict;
use warnings;
use base 'DBIx::Class::Schema';
__PACKAGE__->load_classes(qw/DeepRow NestedRow/);
1;
