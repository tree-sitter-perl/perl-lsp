#!/usr/bin/env perl
# What a DBIC chain means:
#
#   My schema's connect        an object of the schema
#   ->resultset('User')        a resultset of its users
#   ->find(1)                  one user
#   ->name                     the accessor add_columns gives it
#
# and `$rs->search({ email => 'x' })`: `email` is the user's column.
#
# Used by e2e/dbic_parametric.lua.

use strict;
use warnings;

# DBIC itself, as far as this file calls it, so that the demo needs no
# install. What its methods return is the dbic plugin's to say; it says it of
# the files that declare these classes.
package DBIx::Class;
package DBIx::Class::Row; sub new { my ($class) = @_; return bless {}, $class }
use base 'DBIx::Class';
package DBIx::Class::Core;
use base 'DBIx::Class::Row';
package DBIx::Class::Schema;
use base 'DBIx::Class';
sub connect { }
package DBIx::Class::ResultSet;
use base 'DBIx::Class';
sub search { }
sub find { }

package Schema;
use base 'DBIx::Class::Schema';

__PACKAGE__->load_namespaces;

package Schema::Result::User;
use base 'DBIx::Class::Core';

__PACKAGE__->add_columns(
    id    => { data_type => 'integer', is_auto_increment => 1 },
    name  => { data_type => 'varchar', size => 64 },
    email => { data_type => 'varchar', size => 128 },
);

__PACKAGE__->set_primary_key('id');

package main;

my $schema = Schema->connect('dbi:SQLite:demo.db');

# ── (a) chain: resultset -> find -> column accessor ──
my $user = $schema->resultset('User')->find(1);
my $who  = $user->name;

# ── (b) column-key in search args ──
my $rs = $schema->resultset('User');
my $rows = $rs->search({ email => 'x@y' });

1;
