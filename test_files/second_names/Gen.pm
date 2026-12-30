package Gen;
use strict; no warnings;
our %T;
sub obj { bless {}, "Gen" } sub other { bless {}, "Gen::Other" } sub name { "n" } sub yes { 1 }
sub set_ref { ${$_[0]} = $_[1] } sub set_alias { $_[0] = $_[1] } sub call { $_[0]->() } sub each_do { $_[0]->() for 1 }
sub push_to { push @{$_[0]}, $_[1] } sub push_at { } sub clear { @{$_[0]} = () } sub shift_from { shift @{$_[0]} }
sub set_key { $_[0]{$_[1]} = $_[2] } sub del_key { delete $_[0]{$_[1]} } sub clear_h { %{$_[0]} = () }
sub d { my $v = shift; !defined $v ? "undef" : ref $v ? "ref:" . ref $v : ($v =~ /^-?\d+$/ ? "num" : "str") }
sub rs { $T{$_[0]} = d($_[1]) } sub ra { my $i = shift; $T{$i} = "[" . join(",", map { d($_) } @_) . "]" }
sub rh { my ($i, $h) = @_; $T{$i} = "{" . join(",", map { "$_=" . d($h->{$_}) } sort keys %$h) . "}" }
{ package Gen::Other; our @ISA; sub name { "o" } }
{ package Gen::W; sub new { bless { r => $_[1] }, $_[0] } sub fill { ${ $_[0]{r} } = $_[1] } }

sub t0001 {
    my $x;
    $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0001", $x);
}
sub t0002 {
    my $x;
    $x = 's';
    my $p = $x;
    Gen::rs("t0002", $x);
}
sub t0003 {
    my $x;
    my $r = \$x; $$r = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0003", $x);
}
sub t0004 {
    my $x;
    my $r = \$x; $$r = 's';
    my $p = $x;
    Gen::rs("t0004", $x);
}
sub t0005 {
    my $x;
    my $r = \$x; my $q = $r; $$q = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0005", $x);
}
sub t0006 {
    my $x;
    my $r = \$x; my $q = $r; $$q = 's';
    my $p = $x;
    Gen::rs("t0006", $x);
}
sub t0007 {
    my $x;
    my @l = (\$x); ${$l[0]} = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0007", $x);
}
sub t0008 {
    my $x;
    my @l = (\$x); ${$l[0]} = 's';
    my $p = $x;
    Gen::rs("t0008", $x);
}
sub t0009 {
    my $x;
    my $h = { r => \$x }; ${ $h->{r} } = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0009", $x);
}
sub t0010 {
    my $x;
    my $h = { r => \$x }; ${ $h->{r} } = 's';
    my $p = $x;
    Gen::rs("t0010", $x);
}
sub t0011 {
    my $x;
    my $w = Gen::W->new(\$x); $w->fill(Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0011", $x);
}
sub t0012 {
    my $x;
    my $w = Gen::W->new(\$x); $w->fill('s');
    my $p = $x;
    Gen::rs("t0012", $x);
}
sub t0013 {
    my $x;
    Gen::set_ref(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0013", $x);
}
sub t0014 {
    my $x;
    Gen::set_ref(\$x, 's');
    my $p = $x;
    Gen::rs("t0014", $x);
}
sub t0015 {
    my $x;
    Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0015", $x);
}
sub t0016 {
    my $x;
    Gen::set_alias($x, 's');
    my $p = $x;
    Gen::rs("t0016", $x);
}
sub t0017 {
    my $x;
    &Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0017", $x);
}
sub t0018 {
    my $x;
    &Gen::set_alias($x, 's');
    my $p = $x;
    Gen::rs("t0018", $x);
}
sub t0019 {
    my $x;
    my $c = \&Gen::set_alias; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0019", $x);
}
sub t0020 {
    my $x;
    my $c = \&Gen::set_alias; $c->($x, 's');
    my $p = $x;
    Gen::rs("t0020", $x);
}
sub t0021 {
    my $x;
    my $c = sub { $_[0] = $_[1] }; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0021", $x);
}
sub t0022 {
    my $x;
    my $c = sub { $_[0] = $_[1] }; $c->($x, 's');
    my $p = $x;
    Gen::rs("t0022", $x);
}
sub t0023 {
    my $x;
    my $c = sub { $x = Gen::obj() }; $c->();
    my $p = $x;
    $x->name;
    Gen::rs("t0023", $x);
}
sub t0024 {
    my $x;
    my $c = sub { $x = 's' }; $c->();
    my $p = $x;
    Gen::rs("t0024", $x);
}
sub t0025 {
    my $x;
    my $c = sub { $x = Gen::obj() }; Gen::call($c);
    my $p = $x;
    $x->name;
    Gen::rs("t0025", $x);
}
sub t0026 {
    my $x;
    my $c = sub { $x = 's' }; Gen::call($c);
    my $p = $x;
    Gen::rs("t0026", $x);
}
sub t0027 {
    my $x;
    for my $y ($x) { $y = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0027", $x);
}
sub t0028 {
    my $x;
    for my $y ($x) { $y = 's' }
    my $p = $x;
    Gen::rs("t0028", $x);
}
sub t0029 {
    my $x;
    for ($x) { $_ = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0029", $x);
}
sub t0030 {
    my $x;
    for ($x) { $_ = 's' }
    my $p = $x;
    Gen::rs("t0030", $x);
}
sub t0031 {
    my $x;
    my @t = map { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0031", $x);
}
sub t0032 {
    my $x;
    my @t = map { $_ = 's'; 1 } $x;
    my $p = $x;
    Gen::rs("t0032", $x);
}
sub t0033 {
    my $x;
    my @t = grep { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0033", $x);
}
sub t0034 {
    my $x;
    my @t = grep { $_ = 's'; 1 } $x;
    my $p = $x;
    Gen::rs("t0034", $x);
}
sub t0035 {
    my $x;
    $_ = Gen::obj() for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0035", $x);
}
sub t0036 {
    my $x;
    $_ = 's' for $x;
    my $p = $x;
    Gen::rs("t0036", $x);
}
sub t0037 {
    my $x;
    ($x) = (Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0037", $x);
}
sub t0038 {
    my $x;
    ($x) = ('s');
    my $p = $x;
    Gen::rs("t0038", $x);
}
sub t0039 {
    my $x;
    my $z; ($z, $x) = (1, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0039", $x);
}
sub t0040 {
    my $x;
    my $z; ($z, $x) = (1, 's');
    my $p = $x;
    Gen::rs("t0040", $x);
}
sub t0041 {
    my $x;
    $x = Gen::obj() if Gen::yes();
    my $p = $x;
    $x->name;
    Gen::rs("t0041", $x);
}
sub t0042 {
    my $x;
    $x = 's' if Gen::yes();
    my $p = $x;
    Gen::rs("t0042", $x);
}
sub t0043 {
    my $x;
    my $o; (Gen::yes() ? $x : $o) = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0043", $x);
}
sub t0044 {
    my $x;
    my $o; (Gen::yes() ? $x : $o) = 's';
    my $p = $x;
    Gen::rs("t0044", $x);
}
sub t0045 {
    my $x;
    eval q{$x = Gen::obj(); 1} or die $@;
    my $p = $x;
    $x->name;
    Gen::rs("t0045", $x);
}
sub t0046 {
    my $x;
    eval q{$x = 's'; 1} or die $@;
    my $p = $x;
    Gen::rs("t0046", $x);
}
sub t0047 {
    my $x;
    eval { $x = Gen::obj(); die "x\n" };
    my $p = $x;
    $x->name;
    Gen::rs("t0047", $x);
}
sub t0048 {
    my $x;
    eval { $x = 's'; die "x\n" };
    my $p = $x;
    Gen::rs("t0048", $x);
}
sub t0049 {
    my $x;
    { local $_ = \$x; $$_ = Gen::obj(); }
    my $p = $x;
    $x->name;
    Gen::rs("t0049", $x);
}
sub t0050 {
    my $x;
    { local $_ = \$x; $$_ = 's'; }
    my $p = $x;
    Gen::rs("t0050", $x);
}
sub t0051 {
    my $x;
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0051", $x);
}
sub t0052 {
    my $x;
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, 's');
    my $p = $x;
    Gen::rs("t0052", $x);
}
sub t0053 {
    my $x;
    my $m = "set_ref"; Gen->can($m)->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0053", $x);
}
sub t0054 {
    my $x;
    my $m = "set_ref"; Gen->can($m)->(\$x, 's');
    my $p = $x;
    Gen::rs("t0054", $x);
}
sub t0055 {
    my $x;
    my $o = Gen::obj(); ($x, $o) = ($o, $x);
    my $p = $x;
    $x->name;
    Gen::rs("t0055", $x);
}
sub t0056 {
    my $x;
    my $o = 's'; ($x, $o) = ($o, $x);
    my $p = $x;
    Gen::rs("t0056", $x);
}
sub t0057 {
    my $x;
    my $r = \$x; my $rr = \$r; $$$rr = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0057", $x);
}
sub t0058 {
    my $x;
    my $r = \$x; my $rr = \$r; $$$rr = 's';
    my $p = $x;
    Gen::rs("t0058", $x);
}
sub t0059 {
    my $x;
    my @l = (1); Gen::set_alias($_, Gen::obj()) for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0059", $x);
}
sub t0060 {
    my $x;
    my @l = (1); Gen::set_alias($_, 's') for $x;
    my $p = $x;
    Gen::rs("t0060", $x);
}
sub t0061 {
    my $x;
    my $o = $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0061", $x);
}
sub t0062 {
    my $x;
    my $o = $x = 's';
    my $p = $x;
    Gen::rs("t0062", $x);
}
sub t0063 {
    my $x;
    $x ||= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0063", $x);
}
sub t0064 {
    my $x;
    $x ||= 's';
    my $p = $x;
    Gen::rs("t0064", $x);
}
sub t0065 {
    my $x;
    $x //= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0065", $x);
}
sub t0066 {
    my $x;
    $x //= 's';
    my $p = $x;
    Gen::rs("t0066", $x);
}
sub t0067 {
    my $x;
    for my $i (1..2) { $x = Gen::obj() if $i == 2 }
    my $p = $x;
    $x->name;
    Gen::rs("t0067", $x);
}
sub t0068 {
    my $x;
    for my $i (1..2) { $x = 's' if $i == 2 }
    my $p = $x;
    Gen::rs("t0068", $x);
}
sub t0069 {
    my $x;
    my $i = 0; while ($i++ < 1) { $x = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0069", $x);
}
sub t0070 {
    my $x;
    my $i = 0; while ($i++ < 1) { $x = 's' }
    my $p = $x;
    Gen::rs("t0070", $x);
}
sub t0071 {
    my $x;
    my @t = sort { $x = Gen::obj(); $a <=> $b } (2, 1);
    my $p = $x;
    $x->name;
    Gen::rs("t0071", $x);
}
sub t0072 {
    my $x;
    my @t = sort { $x = 's'; $a <=> $b } (2, 1);
    my $p = $x;
    Gen::rs("t0072", $x);
}
sub t0073 {
    my $x;
    Gen::each_do(sub { $x = Gen::obj() });
    my $p = $x;
    $x->name;
    Gen::rs("t0073", $x);
}
sub t0074 {
    my $x;
    Gen::each_do(sub { $x = 's' });
    my $p = $x;
    Gen::rs("t0074", $x);
}
sub t0075 {
    my $x = undef;
    $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0075", $x);
}
sub t0076 {
    my $x = undef;
    my $r = \$x; $$r = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0076", $x);
}
sub t0077 {
    my $x = undef;
    my $r = \$x; my $q = $r; $$q = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0077", $x);
}
sub t0078 {
    my $x = undef;
    my @l = (\$x); ${$l[0]} = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0078", $x);
}
sub t0079 {
    my $x = undef;
    my $h = { r => \$x }; ${ $h->{r} } = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0079", $x);
}
sub t0080 {
    my $x = undef;
    my $w = Gen::W->new(\$x); $w->fill(Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0080", $x);
}
sub t0081 {
    my $x = undef;
    Gen::set_ref(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0081", $x);
}
sub t0082 {
    my $x = undef;
    Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0082", $x);
}
sub t0083 {
    my $x = undef;
    &Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0083", $x);
}
sub t0084 {
    my $x = undef;
    my $c = \&Gen::set_alias; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0084", $x);
}
sub t0085 {
    my $x = undef;
    my $c = sub { $_[0] = $_[1] }; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0085", $x);
}
sub t0086 {
    my $x = undef;
    my $c = sub { $x = Gen::obj() }; $c->();
    my $p = $x;
    $x->name;
    Gen::rs("t0086", $x);
}
sub t0087 {
    my $x = undef;
    my $c = sub { $x = Gen::obj() }; Gen::call($c);
    my $p = $x;
    $x->name;
    Gen::rs("t0087", $x);
}
sub t0088 {
    my $x = undef;
    for my $y ($x) { $y = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0088", $x);
}
sub t0089 {
    my $x = undef;
    for ($x) { $_ = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0089", $x);
}
sub t0090 {
    my $x = undef;
    my @t = map { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0090", $x);
}
sub t0091 {
    my $x = undef;
    my @t = grep { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0091", $x);
}
sub t0092 {
    my $x = undef;
    $_ = Gen::obj() for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0092", $x);
}
sub t0093 {
    my $x = undef;
    ($x) = (Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0093", $x);
}
sub t0094 {
    my $x = undef;
    my $z; ($z, $x) = (1, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0094", $x);
}
sub t0095 {
    my $x = undef;
    $x = Gen::obj() if Gen::yes();
    my $p = $x;
    $x->name;
    Gen::rs("t0095", $x);
}
sub t0096 {
    my $x = undef;
    my $o; (Gen::yes() ? $x : $o) = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0096", $x);
}
sub t0097 {
    my $x = undef;
    eval q{$x = Gen::obj(); 1} or die $@;
    my $p = $x;
    $x->name;
    Gen::rs("t0097", $x);
}
sub t0098 {
    my $x = undef;
    eval { $x = Gen::obj(); die "x\n" };
    my $p = $x;
    $x->name;
    Gen::rs("t0098", $x);
}
sub t0099 {
    my $x = undef;
    { local $_ = \$x; $$_ = Gen::obj(); }
    my $p = $x;
    $x->name;
    Gen::rs("t0099", $x);
}
sub t0100 {
    my $x = undef;
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0100", $x);
}
sub t0101 {
    my $x = undef;
    my $m = "set_ref"; Gen->can($m)->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0101", $x);
}
sub t0102 {
    my $x = undef;
    my $o = Gen::obj(); ($x, $o) = ($o, $x);
    my $p = $x;
    $x->name;
    Gen::rs("t0102", $x);
}
sub t0103 {
    my $x = undef;
    my $r = \$x; my $rr = \$r; $$$rr = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0103", $x);
}
sub t0104 {
    my $x = undef;
    my @l = (1); Gen::set_alias($_, Gen::obj()) for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0104", $x);
}
sub t0105 {
    my $x = undef;
    my $o = $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0105", $x);
}
sub t0106 {
    my $x = undef;
    $x ||= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0106", $x);
}
sub t0107 {
    my $x = undef;
    $x //= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0107", $x);
}
sub t0108 {
    my $x = undef;
    for my $i (1..2) { $x = Gen::obj() if $i == 2 }
    my $p = $x;
    $x->name;
    Gen::rs("t0108", $x);
}
sub t0109 {
    my $x = undef;
    my $i = 0; while ($i++ < 1) { $x = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0109", $x);
}
sub t0110 {
    my $x = undef;
    my @t = sort { $x = Gen::obj(); $a <=> $b } (2, 1);
    my $p = $x;
    $x->name;
    Gen::rs("t0110", $x);
}
sub t0111 {
    my $x = undef;
    Gen::each_do(sub { $x = Gen::obj() });
    my $p = $x;
    $x->name;
    Gen::rs("t0111", $x);
}
sub t0112 {
    my $x = 1;
    $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0112", $x);
}
sub t0113 {
    my $x = 1;
    $x = 's';
    my $p = $x;
    Gen::rs("t0113", $x);
}
sub t0114 {
    my $x = 1;
    my $r = \$x; $$r = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0114", $x);
}
sub t0115 {
    my $x = 1;
    my $r = \$x; $$r = 's';
    my $p = $x;
    Gen::rs("t0115", $x);
}
sub t0116 {
    my $x = 1;
    my $r = \$x; my $q = $r; $$q = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0116", $x);
}
sub t0117 {
    my $x = 1;
    my $r = \$x; my $q = $r; $$q = 's';
    my $p = $x;
    Gen::rs("t0117", $x);
}
sub t0118 {
    my $x = 1;
    my @l = (\$x); ${$l[0]} = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0118", $x);
}
sub t0119 {
    my $x = 1;
    my @l = (\$x); ${$l[0]} = 's';
    my $p = $x;
    Gen::rs("t0119", $x);
}
sub t0120 {
    my $x = 1;
    my $h = { r => \$x }; ${ $h->{r} } = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0120", $x);
}
sub t0121 {
    my $x = 1;
    my $h = { r => \$x }; ${ $h->{r} } = 's';
    my $p = $x;
    Gen::rs("t0121", $x);
}
sub t0122 {
    my $x = 1;
    my $w = Gen::W->new(\$x); $w->fill(Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0122", $x);
}
sub t0123 {
    my $x = 1;
    my $w = Gen::W->new(\$x); $w->fill('s');
    my $p = $x;
    Gen::rs("t0123", $x);
}
sub t0124 {
    my $x = 1;
    Gen::set_ref(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0124", $x);
}
sub t0125 {
    my $x = 1;
    Gen::set_ref(\$x, 's');
    my $p = $x;
    Gen::rs("t0125", $x);
}
sub t0126 {
    my $x = 1;
    Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0126", $x);
}
sub t0127 {
    my $x = 1;
    Gen::set_alias($x, 's');
    my $p = $x;
    Gen::rs("t0127", $x);
}
sub t0128 {
    my $x = 1;
    &Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0128", $x);
}
sub t0129 {
    my $x = 1;
    &Gen::set_alias($x, 's');
    my $p = $x;
    Gen::rs("t0129", $x);
}
sub t0130 {
    my $x = 1;
    my $c = \&Gen::set_alias; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0130", $x);
}
sub t0131 {
    my $x = 1;
    my $c = \&Gen::set_alias; $c->($x, 's');
    my $p = $x;
    Gen::rs("t0131", $x);
}
sub t0132 {
    my $x = 1;
    my $c = sub { $_[0] = $_[1] }; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0132", $x);
}
sub t0133 {
    my $x = 1;
    my $c = sub { $_[0] = $_[1] }; $c->($x, 's');
    my $p = $x;
    Gen::rs("t0133", $x);
}
sub t0134 {
    my $x = 1;
    my $c = sub { $x = Gen::obj() }; $c->();
    my $p = $x;
    $x->name;
    Gen::rs("t0134", $x);
}
sub t0135 {
    my $x = 1;
    my $c = sub { $x = 's' }; $c->();
    my $p = $x;
    Gen::rs("t0135", $x);
}
sub t0136 {
    my $x = 1;
    my $c = sub { $x = Gen::obj() }; Gen::call($c);
    my $p = $x;
    $x->name;
    Gen::rs("t0136", $x);
}
sub t0137 {
    my $x = 1;
    my $c = sub { $x = 's' }; Gen::call($c);
    my $p = $x;
    Gen::rs("t0137", $x);
}
sub t0138 {
    my $x = 1;
    for my $y ($x) { $y = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0138", $x);
}
sub t0139 {
    my $x = 1;
    for my $y ($x) { $y = 's' }
    my $p = $x;
    Gen::rs("t0139", $x);
}
sub t0140 {
    my $x = 1;
    for ($x) { $_ = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0140", $x);
}
sub t0141 {
    my $x = 1;
    for ($x) { $_ = 's' }
    my $p = $x;
    Gen::rs("t0141", $x);
}
sub t0142 {
    my $x = 1;
    my @t = map { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0142", $x);
}
sub t0143 {
    my $x = 1;
    my @t = map { $_ = 's'; 1 } $x;
    my $p = $x;
    Gen::rs("t0143", $x);
}
sub t0144 {
    my $x = 1;
    my @t = grep { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0144", $x);
}
sub t0145 {
    my $x = 1;
    my @t = grep { $_ = 's'; 1 } $x;
    my $p = $x;
    Gen::rs("t0145", $x);
}
sub t0146 {
    my $x = 1;
    $_ = Gen::obj() for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0146", $x);
}
sub t0147 {
    my $x = 1;
    $_ = 's' for $x;
    my $p = $x;
    Gen::rs("t0147", $x);
}
sub t0148 {
    my $x = 1;
    ($x) = (Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0148", $x);
}
sub t0149 {
    my $x = 1;
    ($x) = ('s');
    my $p = $x;
    Gen::rs("t0149", $x);
}
sub t0150 {
    my $x = 1;
    my $z; ($z, $x) = (1, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0150", $x);
}
sub t0151 {
    my $x = 1;
    my $z; ($z, $x) = (1, 's');
    my $p = $x;
    Gen::rs("t0151", $x);
}
sub t0152 {
    my $x = 1;
    $x = Gen::obj() if Gen::yes();
    my $p = $x;
    $x->name;
    Gen::rs("t0152", $x);
}
sub t0153 {
    my $x = 1;
    $x = 's' if Gen::yes();
    my $p = $x;
    Gen::rs("t0153", $x);
}
sub t0154 {
    my $x = 1;
    my $o; (Gen::yes() ? $x : $o) = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0154", $x);
}
sub t0155 {
    my $x = 1;
    my $o; (Gen::yes() ? $x : $o) = 's';
    my $p = $x;
    Gen::rs("t0155", $x);
}
sub t0156 {
    my $x = 1;
    eval q{$x = Gen::obj(); 1} or die $@;
    my $p = $x;
    $x->name;
    Gen::rs("t0156", $x);
}
sub t0157 {
    my $x = 1;
    eval q{$x = 's'; 1} or die $@;
    my $p = $x;
    Gen::rs("t0157", $x);
}
sub t0158 {
    my $x = 1;
    eval { $x = Gen::obj(); die "x\n" };
    my $p = $x;
    $x->name;
    Gen::rs("t0158", $x);
}
sub t0159 {
    my $x = 1;
    eval { $x = 's'; die "x\n" };
    my $p = $x;
    Gen::rs("t0159", $x);
}
sub t0160 {
    my $x = 1;
    { local $_ = \$x; $$_ = Gen::obj(); }
    my $p = $x;
    $x->name;
    Gen::rs("t0160", $x);
}
sub t0161 {
    my $x = 1;
    { local $_ = \$x; $$_ = 's'; }
    my $p = $x;
    Gen::rs("t0161", $x);
}
sub t0162 {
    my $x = 1;
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0162", $x);
}
sub t0163 {
    my $x = 1;
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, 's');
    my $p = $x;
    Gen::rs("t0163", $x);
}
sub t0164 {
    my $x = 1;
    my $m = "set_ref"; Gen->can($m)->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0164", $x);
}
sub t0165 {
    my $x = 1;
    my $m = "set_ref"; Gen->can($m)->(\$x, 's');
    my $p = $x;
    Gen::rs("t0165", $x);
}
sub t0166 {
    my $x = 1;
    my $o = Gen::obj(); ($x, $o) = ($o, $x);
    my $p = $x;
    $x->name;
    Gen::rs("t0166", $x);
}
sub t0167 {
    my $x = 1;
    my $o = 's'; ($x, $o) = ($o, $x);
    my $p = $x;
    Gen::rs("t0167", $x);
}
sub t0168 {
    my $x = 1;
    my $r = \$x; my $rr = \$r; $$$rr = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0168", $x);
}
sub t0169 {
    my $x = 1;
    my $r = \$x; my $rr = \$r; $$$rr = 's';
    my $p = $x;
    Gen::rs("t0169", $x);
}
sub t0170 {
    my $x = 1;
    my @l = (1); Gen::set_alias($_, Gen::obj()) for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0170", $x);
}
sub t0171 {
    my $x = 1;
    my @l = (1); Gen::set_alias($_, 's') for $x;
    my $p = $x;
    Gen::rs("t0171", $x);
}
sub t0172 {
    my $x = 1;
    my $o = $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0172", $x);
}
sub t0173 {
    my $x = 1;
    my $o = $x = 's';
    my $p = $x;
    Gen::rs("t0173", $x);
}
sub t0174 {
    my $x = 1;
    $x ||= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0174", $x);
}
sub t0175 {
    my $x = 1;
    $x ||= 's';
    my $p = $x;
    Gen::rs("t0175", $x);
}
sub t0176 {
    my $x = 1;
    $x //= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0176", $x);
}
sub t0177 {
    my $x = 1;
    $x //= 's';
    my $p = $x;
    Gen::rs("t0177", $x);
}
sub t0178 {
    my $x = 1;
    for my $i (1..2) { $x = Gen::obj() if $i == 2 }
    my $p = $x;
    $x->name;
    Gen::rs("t0178", $x);
}
sub t0179 {
    my $x = 1;
    for my $i (1..2) { $x = 's' if $i == 2 }
    my $p = $x;
    Gen::rs("t0179", $x);
}
sub t0180 {
    my $x = 1;
    my $i = 0; while ($i++ < 1) { $x = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0180", $x);
}
sub t0181 {
    my $x = 1;
    my $i = 0; while ($i++ < 1) { $x = 's' }
    my $p = $x;
    Gen::rs("t0181", $x);
}
sub t0182 {
    my $x = 1;
    my @t = sort { $x = Gen::obj(); $a <=> $b } (2, 1);
    my $p = $x;
    $x->name;
    Gen::rs("t0182", $x);
}
sub t0183 {
    my $x = 1;
    my @t = sort { $x = 's'; $a <=> $b } (2, 1);
    my $p = $x;
    Gen::rs("t0183", $x);
}
sub t0184 {
    my $x = 1;
    Gen::each_do(sub { $x = Gen::obj() });
    my $p = $x;
    $x->name;
    Gen::rs("t0184", $x);
}
sub t0185 {
    my $x = 1;
    Gen::each_do(sub { $x = 's' });
    my $p = $x;
    Gen::rs("t0185", $x);
}
sub t0186 {
    my $x = Gen::other();
    $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0186", $x);
}
sub t0187 {
    my $x = Gen::other();
    my $r = \$x; $$r = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0187", $x);
}
sub t0188 {
    my $x = Gen::other();
    my $r = \$x; my $q = $r; $$q = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0188", $x);
}
sub t0189 {
    my $x = Gen::other();
    my @l = (\$x); ${$l[0]} = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0189", $x);
}
sub t0190 {
    my $x = Gen::other();
    my $h = { r => \$x }; ${ $h->{r} } = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0190", $x);
}
sub t0191 {
    my $x = Gen::other();
    my $w = Gen::W->new(\$x); $w->fill(Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0191", $x);
}
sub t0192 {
    my $x = Gen::other();
    Gen::set_ref(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0192", $x);
}
sub t0193 {
    my $x = Gen::other();
    Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0193", $x);
}
sub t0194 {
    my $x = Gen::other();
    &Gen::set_alias($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0194", $x);
}
sub t0195 {
    my $x = Gen::other();
    my $c = \&Gen::set_alias; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0195", $x);
}
sub t0196 {
    my $x = Gen::other();
    my $c = sub { $_[0] = $_[1] }; $c->($x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0196", $x);
}
sub t0197 {
    my $x = Gen::other();
    my $c = sub { $x = Gen::obj() }; $c->();
    my $p = $x;
    $x->name;
    Gen::rs("t0197", $x);
}
sub t0198 {
    my $x = Gen::other();
    my $c = sub { $x = Gen::obj() }; Gen::call($c);
    my $p = $x;
    $x->name;
    Gen::rs("t0198", $x);
}
sub t0199 {
    my $x = Gen::other();
    for my $y ($x) { $y = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0199", $x);
}
sub t0200 {
    my $x = Gen::other();
    for ($x) { $_ = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0200", $x);
}
sub t0201 {
    my $x = Gen::other();
    my @t = map { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0201", $x);
}
sub t0202 {
    my $x = Gen::other();
    my @t = grep { $_ = Gen::obj(); 1 } $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0202", $x);
}
sub t0203 {
    my $x = Gen::other();
    $_ = Gen::obj() for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0203", $x);
}
sub t0204 {
    my $x = Gen::other();
    ($x) = (Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0204", $x);
}
sub t0205 {
    my $x = Gen::other();
    my $z; ($z, $x) = (1, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0205", $x);
}
sub t0206 {
    my $x = Gen::other();
    $x = Gen::obj() if Gen::yes();
    my $p = $x;
    $x->name;
    Gen::rs("t0206", $x);
}
sub t0207 {
    my $x = Gen::other();
    my $o; (Gen::yes() ? $x : $o) = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0207", $x);
}
sub t0208 {
    my $x = Gen::other();
    eval q{$x = Gen::obj(); 1} or die $@;
    my $p = $x;
    $x->name;
    Gen::rs("t0208", $x);
}
sub t0209 {
    my $x = Gen::other();
    eval { $x = Gen::obj(); die "x\n" };
    my $p = $x;
    $x->name;
    Gen::rs("t0209", $x);
}
sub t0210 {
    my $x = Gen::other();
    { local $_ = \$x; $$_ = Gen::obj(); }
    my $p = $x;
    $x->name;
    Gen::rs("t0210", $x);
}
sub t0211 {
    my $x = Gen::other();
    my %d = (s => sub { ${$_[0]} = $_[1] }); $d{s}->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0211", $x);
}
sub t0212 {
    my $x = Gen::other();
    my $m = "set_ref"; Gen->can($m)->(\$x, Gen::obj());
    my $p = $x;
    $x->name;
    Gen::rs("t0212", $x);
}
sub t0213 {
    my $x = Gen::other();
    my $o = Gen::obj(); ($x, $o) = ($o, $x);
    my $p = $x;
    $x->name;
    Gen::rs("t0213", $x);
}
sub t0214 {
    my $x = Gen::other();
    my $r = \$x; my $rr = \$r; $$$rr = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0214", $x);
}
sub t0215 {
    my $x = Gen::other();
    my @l = (1); Gen::set_alias($_, Gen::obj()) for $x;
    my $p = $x;
    $x->name;
    Gen::rs("t0215", $x);
}
sub t0216 {
    my $x = Gen::other();
    my $o = $x = Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0216", $x);
}
sub t0217 {
    my $x = Gen::other();
    $x ||= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0217", $x);
}
sub t0218 {
    my $x = Gen::other();
    $x //= Gen::obj();
    my $p = $x;
    $x->name;
    Gen::rs("t0218", $x);
}
sub t0219 {
    my $x = Gen::other();
    for my $i (1..2) { $x = Gen::obj() if $i == 2 }
    my $p = $x;
    $x->name;
    Gen::rs("t0219", $x);
}
sub t0220 {
    my $x = Gen::other();
    my $i = 0; while ($i++ < 1) { $x = Gen::obj() }
    my $p = $x;
    $x->name;
    Gen::rs("t0220", $x);
}
sub t0221 {
    my $x = Gen::other();
    my @t = sort { $x = Gen::obj(); $a <=> $b } (2, 1);
    my $p = $x;
    $x->name;
    Gen::rs("t0221", $x);
}
sub t0222 {
    my $x = Gen::other();
    Gen::each_do(sub { $x = Gen::obj() });
    my $p = $x;
    $x->name;
    Gen::rs("t0222", $x);
}
sub t0223 {
    my @a = (undef, undef);
    
    my $p = @a;
    Gen::ra("t0223", @a);
}
sub t0224 {
    my @a = (undef, undef);
    push @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0224", @a);
}
sub t0225 {
    my @a = (undef, undef);
    push @a, 7;
    my $p = @a;
    Gen::ra("t0225", @a);
}
sub t0226 {
    my @a = (undef, undef);
    my $r = \@a; push @$r, Gen::obj();
    my $p = @a;
    Gen::ra("t0226", @a);
}
sub t0227 {
    my @a = (undef, undef);
    my $r = \@a; push @$r, 7;
    my $p = @a;
    Gen::ra("t0227", @a);
}
sub t0228 {
    my @a = (undef, undef);
    Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0228", @a);
}
sub t0229 {
    my @a = (undef, undef);
    Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0229", @a);
}
sub t0230 {
    my @a = (undef, undef);
    Gen::push_at(@a) if 0; Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0230", @a);
}
sub t0231 {
    my @a = (undef, undef);
    Gen::push_at(@a) if 0; Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0231", @a);
}
sub t0232 {
    my @a = (undef, undef);
    for my $e (@a) { $e = Gen::obj() }
    my $p = @a;
    Gen::ra("t0232", @a);
}
sub t0233 {
    my @a = (undef, undef);
    for my $e (@a) { $e = 7 }
    my $p = @a;
    Gen::ra("t0233", @a);
}
sub t0234 {
    my @a = (undef, undef);
    $_ = Gen::obj() for @a;
    my $p = @a;
    Gen::ra("t0234", @a);
}
sub t0235 {
    my @a = (undef, undef);
    $_ = 7 for @a;
    my $p = @a;
    Gen::ra("t0235", @a);
}
sub t0236 {
    my @a = (undef, undef);
    my @t = map { $_ = Gen::obj(); 1 } @a;
    my $p = @a;
    Gen::ra("t0236", @a);
}
sub t0237 {
    my @a = (undef, undef);
    my @t = map { $_ = 7; 1 } @a;
    my $p = @a;
    Gen::ra("t0237", @a);
}
sub t0238 {
    my @a = (undef, undef);
    @a[0, 1] = (Gen::obj(), Gen::obj());
    my $p = @a;
    Gen::ra("t0238", @a);
}
sub t0239 {
    my @a = (undef, undef);
    @a[0, 1] = (7, 7);
    my $p = @a;
    Gen::ra("t0239", @a);
}
sub t0240 {
    my @a = (undef, undef);
    $a[3] = Gen::obj();
    my $p = @a;
    Gen::ra("t0240", @a);
}
sub t0241 {
    my @a = (undef, undef);
    $a[3] = 7;
    my $p = @a;
    Gen::ra("t0241", @a);
}
sub t0242 {
    my @a = (undef, undef);
    $a[-1] = Gen::obj() if @a;
    my $p = @a;
    Gen::ra("t0242", @a);
}
sub t0243 {
    my @a = (undef, undef);
    $a[-1] = 7 if @a;
    my $p = @a;
    Gen::ra("t0243", @a);
}
sub t0244 {
    my @a = (undef, undef);
    my $r = \@a; @$r = ();
    my $p = @a;
    Gen::ra("t0244", @a);
}
sub t0245 {
    my @a = (undef, undef);
    Gen::clear(\@a);
    my $p = @a;
    Gen::ra("t0245", @a);
}
sub t0246 {
    my @a = (undef, undef);
    $#a = 0;
    my $p = @a;
    Gen::ra("t0246", @a);
}
sub t0247 {
    my @a = (undef, undef);
    splice @a, 0, 1, Gen::obj(), Gen::obj();
    my $p = @a;
    Gen::ra("t0247", @a);
}
sub t0248 {
    my @a = (undef, undef);
    splice @a, 0, 1, 7, 7;
    my $p = @a;
    Gen::ra("t0248", @a);
}
sub t0249 {
    my @a = (undef, undef);
    Gen::shift_from(\@a);
    my $p = @a;
    Gen::ra("t0249", @a);
}
sub t0250 {
    my @a = (undef, undef);
    @a = reverse @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0250", @a);
}
sub t0251 {
    my @a = (undef, undef);
    @a = reverse @a, 7;
    my $p = @a;
    Gen::ra("t0251", @a);
}
sub t0252 {
    my @a = (undef, undef);
    my $r = \$a[0]; $$r = Gen::obj();
    my $p = @a;
    Gen::ra("t0252", @a);
}
sub t0253 {
    my @a = (undef, undef);
    my $r = \$a[0]; $$r = 7;
    my $p = @a;
    Gen::ra("t0253", @a);
}
sub t0254 {
    my @a = (undef, undef);
    Gen::set_alias($a[0], Gen::obj());
    my $p = @a;
    Gen::ra("t0254", @a);
}
sub t0255 {
    my @a = (undef, undef);
    Gen::set_alias($a[0], 7);
    my $p = @a;
    Gen::ra("t0255", @a);
}
sub t0256 {
    my @a = (undef, undef);
    my $c = sub { push @a, Gen::obj() }; $c->();
    my $p = @a;
    Gen::ra("t0256", @a);
}
sub t0257 {
    my @a = (undef, undef);
    my $c = sub { push @a, 7 }; $c->();
    my $p = @a;
    Gen::ra("t0257", @a);
}
sub t0258 {
    my @a = (undef, undef);
    @a[0, 1] = @a[1, 0]; $a[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0258", @a);
}
sub t0259 {
    my @a = (undef, undef);
    @a[0, 1] = @a[1, 0]; $a[0] = 7;
    my $p = @a;
    Gen::ra("t0259", @a);
}
sub t0260 {
    my @a = (undef, undef);
    Gen::each_do(sub { unshift @a, Gen::obj() });
    my $p = @a;
    Gen::ra("t0260", @a);
}
sub t0261 {
    my @a = (undef, undef);
    Gen::each_do(sub { unshift @a, 7 });
    my $p = @a;
    Gen::ra("t0261", @a);
}
sub t0262 {
    my @a = (undef, undef);
    delete $a[1] if @a > 1;
    my $p = @a;
    Gen::ra("t0262", @a);
}
sub t0263 {
    my @a = (undef, undef);
    @a = grep { defined } @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0263", @a);
}
sub t0264 {
    my @a = (undef, undef);
    @a = grep { defined } @a, 7;
    my $p = @a;
    Gen::ra("t0264", @a);
}
sub t0265 {
    my @a = (undef, undef);
    my $r = \@a; my $q = $r; $q->[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0265", @a);
}
sub t0266 {
    my @a = (undef, undef);
    my $r = \@a; my $q = $r; $q->[0] = 7;
    my $p = @a;
    Gen::ra("t0266", @a);
}
sub t0267 {
    my @a = (1, 2);
    
    my $p = @a;
    Gen::ra("t0267", @a);
}
sub t0268 {
    my @a = (1, 2);
    push @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0268", @a);
}
sub t0269 {
    my @a = (1, 2);
    push @a, 7;
    my $p = @a;
    Gen::ra("t0269", @a);
}
sub t0270 {
    my @a = (1, 2);
    my $r = \@a; push @$r, Gen::obj();
    my $p = @a;
    Gen::ra("t0270", @a);
}
sub t0271 {
    my @a = (1, 2);
    my $r = \@a; push @$r, 7;
    my $p = @a;
    Gen::ra("t0271", @a);
}
sub t0272 {
    my @a = (1, 2);
    Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0272", @a);
}
sub t0273 {
    my @a = (1, 2);
    Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0273", @a);
}
sub t0274 {
    my @a = (1, 2);
    Gen::push_at(@a) if 0; Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0274", @a);
}
sub t0275 {
    my @a = (1, 2);
    Gen::push_at(@a) if 0; Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0275", @a);
}
sub t0276 {
    my @a = (1, 2);
    for my $e (@a) { $e = Gen::obj() }
    my $p = @a;
    Gen::ra("t0276", @a);
}
sub t0277 {
    my @a = (1, 2);
    for my $e (@a) { $e = 7 }
    my $p = @a;
    Gen::ra("t0277", @a);
}
sub t0278 {
    my @a = (1, 2);
    $_ = Gen::obj() for @a;
    my $p = @a;
    Gen::ra("t0278", @a);
}
sub t0279 {
    my @a = (1, 2);
    $_ = 7 for @a;
    my $p = @a;
    Gen::ra("t0279", @a);
}
sub t0280 {
    my @a = (1, 2);
    my @t = map { $_ = Gen::obj(); 1 } @a;
    my $p = @a;
    Gen::ra("t0280", @a);
}
sub t0281 {
    my @a = (1, 2);
    my @t = map { $_ = 7; 1 } @a;
    my $p = @a;
    Gen::ra("t0281", @a);
}
sub t0282 {
    my @a = (1, 2);
    @a[0, 1] = (Gen::obj(), Gen::obj());
    my $p = @a;
    Gen::ra("t0282", @a);
}
sub t0283 {
    my @a = (1, 2);
    @a[0, 1] = (7, 7);
    my $p = @a;
    Gen::ra("t0283", @a);
}
sub t0284 {
    my @a = (1, 2);
    $a[3] = Gen::obj();
    my $p = @a;
    Gen::ra("t0284", @a);
}
sub t0285 {
    my @a = (1, 2);
    $a[3] = 7;
    my $p = @a;
    Gen::ra("t0285", @a);
}
sub t0286 {
    my @a = (1, 2);
    $a[-1] = Gen::obj() if @a;
    my $p = @a;
    Gen::ra("t0286", @a);
}
sub t0287 {
    my @a = (1, 2);
    $a[-1] = 7 if @a;
    my $p = @a;
    Gen::ra("t0287", @a);
}
sub t0288 {
    my @a = (1, 2);
    my $r = \@a; @$r = ();
    my $p = @a;
    Gen::ra("t0288", @a);
}
sub t0289 {
    my @a = (1, 2);
    Gen::clear(\@a);
    my $p = @a;
    Gen::ra("t0289", @a);
}
sub t0290 {
    my @a = (1, 2);
    $#a = 0;
    my $p = @a;
    Gen::ra("t0290", @a);
}
sub t0291 {
    my @a = (1, 2);
    splice @a, 0, 1, Gen::obj(), Gen::obj();
    my $p = @a;
    Gen::ra("t0291", @a);
}
sub t0292 {
    my @a = (1, 2);
    splice @a, 0, 1, 7, 7;
    my $p = @a;
    Gen::ra("t0292", @a);
}
sub t0293 {
    my @a = (1, 2);
    Gen::shift_from(\@a);
    my $p = @a;
    Gen::ra("t0293", @a);
}
sub t0294 {
    my @a = (1, 2);
    @a = reverse @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0294", @a);
}
sub t0295 {
    my @a = (1, 2);
    @a = reverse @a, 7;
    my $p = @a;
    Gen::ra("t0295", @a);
}
sub t0296 {
    my @a = (1, 2);
    my $r = \$a[0]; $$r = Gen::obj();
    my $p = @a;
    Gen::ra("t0296", @a);
}
sub t0297 {
    my @a = (1, 2);
    my $r = \$a[0]; $$r = 7;
    my $p = @a;
    Gen::ra("t0297", @a);
}
sub t0298 {
    my @a = (1, 2);
    Gen::set_alias($a[0], Gen::obj());
    my $p = @a;
    Gen::ra("t0298", @a);
}
sub t0299 {
    my @a = (1, 2);
    Gen::set_alias($a[0], 7);
    my $p = @a;
    Gen::ra("t0299", @a);
}
sub t0300 {
    my @a = (1, 2);
    my $c = sub { push @a, Gen::obj() }; $c->();
    my $p = @a;
    Gen::ra("t0300", @a);
}
sub t0301 {
    my @a = (1, 2);
    my $c = sub { push @a, 7 }; $c->();
    my $p = @a;
    Gen::ra("t0301", @a);
}
sub t0302 {
    my @a = (1, 2);
    @a[0, 1] = @a[1, 0]; $a[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0302", @a);
}
sub t0303 {
    my @a = (1, 2);
    @a[0, 1] = @a[1, 0]; $a[0] = 7;
    my $p = @a;
    Gen::ra("t0303", @a);
}
sub t0304 {
    my @a = (1, 2);
    Gen::each_do(sub { unshift @a, Gen::obj() });
    my $p = @a;
    Gen::ra("t0304", @a);
}
sub t0305 {
    my @a = (1, 2);
    Gen::each_do(sub { unshift @a, 7 });
    my $p = @a;
    Gen::ra("t0305", @a);
}
sub t0306 {
    my @a = (1, 2);
    delete $a[1] if @a > 1;
    my $p = @a;
    Gen::ra("t0306", @a);
}
sub t0307 {
    my @a = (1, 2);
    @a = grep { defined } @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0307", @a);
}
sub t0308 {
    my @a = (1, 2);
    @a = grep { defined } @a, 7;
    my $p = @a;
    Gen::ra("t0308", @a);
}
sub t0309 {
    my @a = (1, 2);
    my $r = \@a; my $q = $r; $q->[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0309", @a);
}
sub t0310 {
    my @a = (1, 2);
    my $r = \@a; my $q = $r; $q->[0] = 7;
    my $p = @a;
    Gen::ra("t0310", @a);
}
sub t0311 {
    my @a;
    
    my $p = @a;
    Gen::ra("t0311", @a);
}
sub t0312 {
    my @a;
    push @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0312", @a);
}
sub t0313 {
    my @a;
    push @a, 7;
    my $p = @a;
    Gen::ra("t0313", @a);
}
sub t0314 {
    my @a;
    my $r = \@a; push @$r, Gen::obj();
    my $p = @a;
    Gen::ra("t0314", @a);
}
sub t0315 {
    my @a;
    my $r = \@a; push @$r, 7;
    my $p = @a;
    Gen::ra("t0315", @a);
}
sub t0316 {
    my @a;
    Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0316", @a);
}
sub t0317 {
    my @a;
    Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0317", @a);
}
sub t0318 {
    my @a;
    Gen::push_at(@a) if 0; Gen::push_to(\@a, Gen::obj());
    my $p = @a;
    Gen::ra("t0318", @a);
}
sub t0319 {
    my @a;
    Gen::push_at(@a) if 0; Gen::push_to(\@a, 7);
    my $p = @a;
    Gen::ra("t0319", @a);
}
sub t0320 {
    my @a;
    for my $e (@a) { $e = Gen::obj() }
    my $p = @a;
    Gen::ra("t0320", @a);
}
sub t0321 {
    my @a;
    for my $e (@a) { $e = 7 }
    my $p = @a;
    Gen::ra("t0321", @a);
}
sub t0322 {
    my @a;
    $_ = Gen::obj() for @a;
    my $p = @a;
    Gen::ra("t0322", @a);
}
sub t0323 {
    my @a;
    $_ = 7 for @a;
    my $p = @a;
    Gen::ra("t0323", @a);
}
sub t0324 {
    my @a;
    my @t = map { $_ = Gen::obj(); 1 } @a;
    my $p = @a;
    Gen::ra("t0324", @a);
}
sub t0325 {
    my @a;
    my @t = map { $_ = 7; 1 } @a;
    my $p = @a;
    Gen::ra("t0325", @a);
}
sub t0326 {
    my @a;
    @a[0, 1] = (Gen::obj(), Gen::obj());
    my $p = @a;
    Gen::ra("t0326", @a);
}
sub t0327 {
    my @a;
    @a[0, 1] = (7, 7);
    my $p = @a;
    Gen::ra("t0327", @a);
}
sub t0328 {
    my @a;
    $a[3] = Gen::obj();
    my $p = @a;
    Gen::ra("t0328", @a);
}
sub t0329 {
    my @a;
    $a[3] = 7;
    my $p = @a;
    Gen::ra("t0329", @a);
}
sub t0330 {
    my @a;
    $a[-1] = Gen::obj() if @a;
    my $p = @a;
    Gen::ra("t0330", @a);
}
sub t0331 {
    my @a;
    $a[-1] = 7 if @a;
    my $p = @a;
    Gen::ra("t0331", @a);
}
sub t0332 {
    my @a;
    my $r = \@a; @$r = ();
    my $p = @a;
    Gen::ra("t0332", @a);
}
sub t0333 {
    my @a;
    Gen::clear(\@a);
    my $p = @a;
    Gen::ra("t0333", @a);
}
sub t0334 {
    my @a;
    $#a = 0;
    my $p = @a;
    Gen::ra("t0334", @a);
}
sub t0335 {
    my @a;
    splice @a, 0, 1, Gen::obj(), Gen::obj();
    my $p = @a;
    Gen::ra("t0335", @a);
}
sub t0336 {
    my @a;
    splice @a, 0, 1, 7, 7;
    my $p = @a;
    Gen::ra("t0336", @a);
}
sub t0337 {
    my @a;
    Gen::shift_from(\@a);
    my $p = @a;
    Gen::ra("t0337", @a);
}
sub t0338 {
    my @a;
    @a = reverse @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0338", @a);
}
sub t0339 {
    my @a;
    @a = reverse @a, 7;
    my $p = @a;
    Gen::ra("t0339", @a);
}
sub t0340 {
    my @a;
    my $r = \$a[0]; $$r = Gen::obj();
    my $p = @a;
    Gen::ra("t0340", @a);
}
sub t0341 {
    my @a;
    my $r = \$a[0]; $$r = 7;
    my $p = @a;
    Gen::ra("t0341", @a);
}
sub t0342 {
    my @a;
    Gen::set_alias($a[0], Gen::obj());
    my $p = @a;
    Gen::ra("t0342", @a);
}
sub t0343 {
    my @a;
    Gen::set_alias($a[0], 7);
    my $p = @a;
    Gen::ra("t0343", @a);
}
sub t0344 {
    my @a;
    my $c = sub { push @a, Gen::obj() }; $c->();
    my $p = @a;
    Gen::ra("t0344", @a);
}
sub t0345 {
    my @a;
    my $c = sub { push @a, 7 }; $c->();
    my $p = @a;
    Gen::ra("t0345", @a);
}
sub t0346 {
    my @a;
    @a[0, 1] = @a[1, 0]; $a[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0346", @a);
}
sub t0347 {
    my @a;
    @a[0, 1] = @a[1, 0]; $a[0] = 7;
    my $p = @a;
    Gen::ra("t0347", @a);
}
sub t0348 {
    my @a;
    Gen::each_do(sub { unshift @a, Gen::obj() });
    my $p = @a;
    Gen::ra("t0348", @a);
}
sub t0349 {
    my @a;
    Gen::each_do(sub { unshift @a, 7 });
    my $p = @a;
    Gen::ra("t0349", @a);
}
sub t0350 {
    my @a;
    delete $a[1] if @a > 1;
    my $p = @a;
    Gen::ra("t0350", @a);
}
sub t0351 {
    my @a;
    @a = grep { defined } @a, Gen::obj();
    my $p = @a;
    Gen::ra("t0351", @a);
}
sub t0352 {
    my @a;
    @a = grep { defined } @a, 7;
    my $p = @a;
    Gen::ra("t0352", @a);
}
sub t0353 {
    my @a;
    my $r = \@a; my $q = $r; $q->[0] = Gen::obj();
    my $p = @a;
    Gen::ra("t0353", @a);
}
sub t0354 {
    my @a;
    my $r = \@a; my $q = $r; $q->[0] = 7;
    my $p = @a;
    Gen::ra("t0354", @a);
}
sub t0355 {
    my %h = (k => undef);
    
    my $p = %h;
    Gen::rh("t0355", \%h);
}
sub t0356 {
    my %h = (k => undef);
    $h{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0356", \%h);
}
sub t0357 {
    my %h = (k => undef);
    $h{k} = 7;
    my $p = %h;
    Gen::rh("t0357", \%h);
}
sub t0358 {
    my %h = (k => undef);
    my $r = \%h; $r->{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0358", \%h);
}
sub t0359 {
    my %h = (k => undef);
    my $r = \%h; $r->{k} = 7;
    my $p = %h;
    Gen::rh("t0359", \%h);
}
sub t0360 {
    my %h = (k => undef);
    my $r = \%h; my $q = $r; $q->{n} = Gen::obj();
    my $p = %h;
    Gen::rh("t0360", \%h);
}
sub t0361 {
    my %h = (k => undef);
    my $r = \%h; my $q = $r; $q->{n} = 7;
    my $p = %h;
    Gen::rh("t0361", \%h);
}
sub t0362 {
    my %h = (k => undef);
    Gen::set_key(\%h, "k", Gen::obj());
    my $p = %h;
    Gen::rh("t0362", \%h);
}
sub t0363 {
    my %h = (k => undef);
    Gen::set_key(\%h, "k", 7);
    my $p = %h;
    Gen::rh("t0363", \%h);
}
sub t0364 {
    my %h = (k => undef);
    Gen::set_key(\%h, "n", Gen::obj());
    my $p = %h;
    Gen::rh("t0364", \%h);
}
sub t0365 {
    my %h = (k => undef);
    Gen::set_key(\%h, "n", 7);
    my $p = %h;
    Gen::rh("t0365", \%h);
}
sub t0366 {
    my %h = (k => undef);
    for my $v (values %h) { $v = Gen::obj() }
    my $p = %h;
    Gen::rh("t0366", \%h);
}
sub t0367 {
    my %h = (k => undef);
    for my $v (values %h) { $v = 7 }
    my $p = %h;
    Gen::rh("t0367", \%h);
}
sub t0368 {
    my %h = (k => undef);
    $_ = Gen::obj() for values %h;
    my $p = %h;
    Gen::rh("t0368", \%h);
}
sub t0369 {
    my %h = (k => undef);
    $_ = 7 for values %h;
    my $p = %h;
    Gen::rh("t0369", \%h);
}
sub t0370 {
    my %h = (k => undef);
    @h{qw(k n)} = (Gen::obj(), Gen::obj());
    my $p = %h;
    Gen::rh("t0370", \%h);
}
sub t0371 {
    my %h = (k => undef);
    @h{qw(k n)} = (7, 7);
    my $p = %h;
    Gen::rh("t0371", \%h);
}
sub t0372 {
    my %h = (k => undef);
    delete $h{k};
    my $p = %h;
    Gen::rh("t0372", \%h);
}
sub t0373 {
    my %h = (k => undef);
    Gen::del_key(\%h, "k");
    my $p = %h;
    Gen::rh("t0373", \%h);
}
sub t0374 {
    my %h = (k => undef);
    Gen::clear_h(\%h);
    my $p = %h;
    Gen::rh("t0374", \%h);
}
sub t0375 {
    my %h = (k => undef);
    my $r = \%h; %$r = ();
    my $p = %h;
    Gen::rh("t0375", \%h);
}
sub t0376 {
    my %h = (k => undef);
    my $r = \$h{k}; $$r = Gen::obj();
    my $p = %h;
    Gen::rh("t0376", \%h);
}
sub t0377 {
    my %h = (k => undef);
    my $r = \$h{k}; $$r = 7;
    my $p = %h;
    Gen::rh("t0377", \%h);
}
sub t0378 {
    my %h = (k => undef);
    Gen::set_alias($h{k}, Gen::obj());
    my $p = %h;
    Gen::rh("t0378", \%h);
}
sub t0379 {
    my %h = (k => undef);
    Gen::set_alias($h{k}, 7);
    my $p = %h;
    Gen::rh("t0379", \%h);
}
sub t0380 {
    my %h = (k => undef);
    my $c = sub { $h{n} = Gen::obj() }; $c->();
    my $p = %h;
    Gen::rh("t0380", \%h);
}
sub t0381 {
    my %h = (k => undef);
    my $c = sub { $h{n} = 7 }; $c->();
    my $p = %h;
    Gen::rh("t0381", \%h);
}
sub t0382 {
    my %h = (k => undef);
    %h = (%h, n => Gen::obj());
    my $p = %h;
    Gen::rh("t0382", \%h);
}
sub t0383 {
    my %h = (k => undef);
    %h = (%h, n => 7);
    my $p = %h;
    Gen::rh("t0383", \%h);
}
sub t0384 {
    my %h = (k => undef);
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = Gen::obj();
    my $p = %h;
    Gen::rh("t0384", \%h);
}
sub t0385 {
    my %h = (k => undef);
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = 7;
    my $p = %h;
    Gen::rh("t0385", \%h);
}
sub t0386 {
    my %h = (k => undef);
    while (my ($k, $v) = each %h) { $h{$k} = Gen::obj() }
    my $p = %h;
    Gen::rh("t0386", \%h);
}
sub t0387 {
    my %h = (k => undef);
    while (my ($k, $v) = each %h) { $h{$k} = 7 }
    my $p = %h;
    Gen::rh("t0387", \%h);
}
sub t0388 {
    my %h = (k => undef);
    $h{n}{m} = Gen::obj();
    my $p = %h;
    Gen::rh("t0388", \%h);
}
sub t0389 {
    my %h = (k => undef);
    $h{n}{m} = 7;
    my $p = %h;
    Gen::rh("t0389", \%h);
}
sub t0390 {
    my %h = (k => undef);
    %h = map { $_ => Gen::obj() } qw(k n);
    my $p = %h;
    Gen::rh("t0390", \%h);
}
sub t0391 {
    my %h = (k => undef);
    %h = map { $_ => 7 } qw(k n);
    my $p = %h;
    Gen::rh("t0391", \%h);
}
sub t0392 {
    my %h = (k => undef);
    my $t = exists $h{n}{m};
    my $p = %h;
    Gen::rh("t0392", \%h);
}
sub t0393 {
    my %h = (k => 1);
    
    my $p = %h;
    Gen::rh("t0393", \%h);
}
sub t0394 {
    my %h = (k => 1);
    $h{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0394", \%h);
}
sub t0395 {
    my %h = (k => 1);
    $h{k} = 7;
    my $p = %h;
    Gen::rh("t0395", \%h);
}
sub t0396 {
    my %h = (k => 1);
    my $r = \%h; $r->{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0396", \%h);
}
sub t0397 {
    my %h = (k => 1);
    my $r = \%h; $r->{k} = 7;
    my $p = %h;
    Gen::rh("t0397", \%h);
}
sub t0398 {
    my %h = (k => 1);
    my $r = \%h; my $q = $r; $q->{n} = Gen::obj();
    my $p = %h;
    Gen::rh("t0398", \%h);
}
sub t0399 {
    my %h = (k => 1);
    my $r = \%h; my $q = $r; $q->{n} = 7;
    my $p = %h;
    Gen::rh("t0399", \%h);
}
sub t0400 {
    my %h = (k => 1);
    Gen::set_key(\%h, "k", Gen::obj());
    my $p = %h;
    Gen::rh("t0400", \%h);
}
sub t0401 {
    my %h = (k => 1);
    Gen::set_key(\%h, "k", 7);
    my $p = %h;
    Gen::rh("t0401", \%h);
}
sub t0402 {
    my %h = (k => 1);
    Gen::set_key(\%h, "n", Gen::obj());
    my $p = %h;
    Gen::rh("t0402", \%h);
}
sub t0403 {
    my %h = (k => 1);
    Gen::set_key(\%h, "n", 7);
    my $p = %h;
    Gen::rh("t0403", \%h);
}
sub t0404 {
    my %h = (k => 1);
    for my $v (values %h) { $v = Gen::obj() }
    my $p = %h;
    Gen::rh("t0404", \%h);
}
sub t0405 {
    my %h = (k => 1);
    for my $v (values %h) { $v = 7 }
    my $p = %h;
    Gen::rh("t0405", \%h);
}
sub t0406 {
    my %h = (k => 1);
    $_ = Gen::obj() for values %h;
    my $p = %h;
    Gen::rh("t0406", \%h);
}
sub t0407 {
    my %h = (k => 1);
    $_ = 7 for values %h;
    my $p = %h;
    Gen::rh("t0407", \%h);
}
sub t0408 {
    my %h = (k => 1);
    @h{qw(k n)} = (Gen::obj(), Gen::obj());
    my $p = %h;
    Gen::rh("t0408", \%h);
}
sub t0409 {
    my %h = (k => 1);
    @h{qw(k n)} = (7, 7);
    my $p = %h;
    Gen::rh("t0409", \%h);
}
sub t0410 {
    my %h = (k => 1);
    delete $h{k};
    my $p = %h;
    Gen::rh("t0410", \%h);
}
sub t0411 {
    my %h = (k => 1);
    Gen::del_key(\%h, "k");
    my $p = %h;
    Gen::rh("t0411", \%h);
}
sub t0412 {
    my %h = (k => 1);
    Gen::clear_h(\%h);
    my $p = %h;
    Gen::rh("t0412", \%h);
}
sub t0413 {
    my %h = (k => 1);
    my $r = \%h; %$r = ();
    my $p = %h;
    Gen::rh("t0413", \%h);
}
sub t0414 {
    my %h = (k => 1);
    my $r = \$h{k}; $$r = Gen::obj();
    my $p = %h;
    Gen::rh("t0414", \%h);
}
sub t0415 {
    my %h = (k => 1);
    my $r = \$h{k}; $$r = 7;
    my $p = %h;
    Gen::rh("t0415", \%h);
}
sub t0416 {
    my %h = (k => 1);
    Gen::set_alias($h{k}, Gen::obj());
    my $p = %h;
    Gen::rh("t0416", \%h);
}
sub t0417 {
    my %h = (k => 1);
    Gen::set_alias($h{k}, 7);
    my $p = %h;
    Gen::rh("t0417", \%h);
}
sub t0418 {
    my %h = (k => 1);
    my $c = sub { $h{n} = Gen::obj() }; $c->();
    my $p = %h;
    Gen::rh("t0418", \%h);
}
sub t0419 {
    my %h = (k => 1);
    my $c = sub { $h{n} = 7 }; $c->();
    my $p = %h;
    Gen::rh("t0419", \%h);
}
sub t0420 {
    my %h = (k => 1);
    %h = (%h, n => Gen::obj());
    my $p = %h;
    Gen::rh("t0420", \%h);
}
sub t0421 {
    my %h = (k => 1);
    %h = (%h, n => 7);
    my $p = %h;
    Gen::rh("t0421", \%h);
}
sub t0422 {
    my %h = (k => 1);
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = Gen::obj();
    my $p = %h;
    Gen::rh("t0422", \%h);
}
sub t0423 {
    my %h = (k => 1);
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = 7;
    my $p = %h;
    Gen::rh("t0423", \%h);
}
sub t0424 {
    my %h = (k => 1);
    while (my ($k, $v) = each %h) { $h{$k} = Gen::obj() }
    my $p = %h;
    Gen::rh("t0424", \%h);
}
sub t0425 {
    my %h = (k => 1);
    while (my ($k, $v) = each %h) { $h{$k} = 7 }
    my $p = %h;
    Gen::rh("t0425", \%h);
}
sub t0426 {
    my %h = (k => 1);
    $h{n}{m} = Gen::obj();
    my $p = %h;
    Gen::rh("t0426", \%h);
}
sub t0427 {
    my %h = (k => 1);
    $h{n}{m} = 7;
    my $p = %h;
    Gen::rh("t0427", \%h);
}
sub t0428 {
    my %h = (k => 1);
    %h = map { $_ => Gen::obj() } qw(k n);
    my $p = %h;
    Gen::rh("t0428", \%h);
}
sub t0429 {
    my %h = (k => 1);
    %h = map { $_ => 7 } qw(k n);
    my $p = %h;
    Gen::rh("t0429", \%h);
}
sub t0430 {
    my %h = (k => 1);
    my $t = exists $h{n}{m};
    my $p = %h;
    Gen::rh("t0430", \%h);
}
sub t0431 {
    my %h;
    
    my $p = %h;
    Gen::rh("t0431", \%h);
}
sub t0432 {
    my %h;
    $h{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0432", \%h);
}
sub t0433 {
    my %h;
    $h{k} = 7;
    my $p = %h;
    Gen::rh("t0433", \%h);
}
sub t0434 {
    my %h;
    my $r = \%h; $r->{k} = Gen::obj();
    my $p = %h;
    Gen::rh("t0434", \%h);
}
sub t0435 {
    my %h;
    my $r = \%h; $r->{k} = 7;
    my $p = %h;
    Gen::rh("t0435", \%h);
}
sub t0436 {
    my %h;
    my $r = \%h; my $q = $r; $q->{n} = Gen::obj();
    my $p = %h;
    Gen::rh("t0436", \%h);
}
sub t0437 {
    my %h;
    my $r = \%h; my $q = $r; $q->{n} = 7;
    my $p = %h;
    Gen::rh("t0437", \%h);
}
sub t0438 {
    my %h;
    Gen::set_key(\%h, "k", Gen::obj());
    my $p = %h;
    Gen::rh("t0438", \%h);
}
sub t0439 {
    my %h;
    Gen::set_key(\%h, "k", 7);
    my $p = %h;
    Gen::rh("t0439", \%h);
}
sub t0440 {
    my %h;
    Gen::set_key(\%h, "n", Gen::obj());
    my $p = %h;
    Gen::rh("t0440", \%h);
}
sub t0441 {
    my %h;
    Gen::set_key(\%h, "n", 7);
    my $p = %h;
    Gen::rh("t0441", \%h);
}
sub t0442 {
    my %h;
    for my $v (values %h) { $v = Gen::obj() }
    my $p = %h;
    Gen::rh("t0442", \%h);
}
sub t0443 {
    my %h;
    for my $v (values %h) { $v = 7 }
    my $p = %h;
    Gen::rh("t0443", \%h);
}
sub t0444 {
    my %h;
    $_ = Gen::obj() for values %h;
    my $p = %h;
    Gen::rh("t0444", \%h);
}
sub t0445 {
    my %h;
    $_ = 7 for values %h;
    my $p = %h;
    Gen::rh("t0445", \%h);
}
sub t0446 {
    my %h;
    @h{qw(k n)} = (Gen::obj(), Gen::obj());
    my $p = %h;
    Gen::rh("t0446", \%h);
}
sub t0447 {
    my %h;
    @h{qw(k n)} = (7, 7);
    my $p = %h;
    Gen::rh("t0447", \%h);
}
sub t0448 {
    my %h;
    delete $h{k};
    my $p = %h;
    Gen::rh("t0448", \%h);
}
sub t0449 {
    my %h;
    Gen::del_key(\%h, "k");
    my $p = %h;
    Gen::rh("t0449", \%h);
}
sub t0450 {
    my %h;
    Gen::clear_h(\%h);
    my $p = %h;
    Gen::rh("t0450", \%h);
}
sub t0451 {
    my %h;
    my $r = \%h; %$r = ();
    my $p = %h;
    Gen::rh("t0451", \%h);
}
sub t0452 {
    my %h;
    my $r = \$h{k}; $$r = Gen::obj();
    my $p = %h;
    Gen::rh("t0452", \%h);
}
sub t0453 {
    my %h;
    my $r = \$h{k}; $$r = 7;
    my $p = %h;
    Gen::rh("t0453", \%h);
}
sub t0454 {
    my %h;
    Gen::set_alias($h{k}, Gen::obj());
    my $p = %h;
    Gen::rh("t0454", \%h);
}
sub t0455 {
    my %h;
    Gen::set_alias($h{k}, 7);
    my $p = %h;
    Gen::rh("t0455", \%h);
}
sub t0456 {
    my %h;
    my $c = sub { $h{n} = Gen::obj() }; $c->();
    my $p = %h;
    Gen::rh("t0456", \%h);
}
sub t0457 {
    my %h;
    my $c = sub { $h{n} = 7 }; $c->();
    my $p = %h;
    Gen::rh("t0457", \%h);
}
sub t0458 {
    my %h;
    %h = (%h, n => Gen::obj());
    my $p = %h;
    Gen::rh("t0458", \%h);
}
sub t0459 {
    my %h;
    %h = (%h, n => 7);
    my $p = %h;
    Gen::rh("t0459", \%h);
}
sub t0460 {
    my %h;
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = Gen::obj();
    my $p = %h;
    Gen::rh("t0460", \%h);
}
sub t0461 {
    my %h;
    my $key = Gen::yes() ? "n" : "k"; $h{$key} = 7;
    my $p = %h;
    Gen::rh("t0461", \%h);
}
sub t0462 {
    my %h;
    while (my ($k, $v) = each %h) { $h{$k} = Gen::obj() }
    my $p = %h;
    Gen::rh("t0462", \%h);
}
sub t0463 {
    my %h;
    while (my ($k, $v) = each %h) { $h{$k} = 7 }
    my $p = %h;
    Gen::rh("t0463", \%h);
}
sub t0464 {
    my %h;
    $h{n}{m} = Gen::obj();
    my $p = %h;
    Gen::rh("t0464", \%h);
}
sub t0465 {
    my %h;
    $h{n}{m} = 7;
    my $p = %h;
    Gen::rh("t0465", \%h);
}
sub t0466 {
    my %h;
    %h = map { $_ => Gen::obj() } qw(k n);
    my $p = %h;
    Gen::rh("t0466", \%h);
}
sub t0467 {
    my %h;
    %h = map { $_ => 7 } qw(k n);
    my $p = %h;
    Gen::rh("t0467", \%h);
}
sub t0468 {
    my %h;
    my $t = exists $h{n}{m};
    my $p = %h;
    Gen::rh("t0468", \%h);
}
1;
