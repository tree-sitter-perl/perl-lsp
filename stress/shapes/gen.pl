#!/usr/bin/env perl
# Writes the generated cases of the shape stress corpus into lib/: the ones
# whose size is the point (a chain is as long as its source), and the ones
# made of several files, each a directory of its own.
use strict;
use warnings;
my $lib = shift // 'lib';
sub emit_as { my ($file, $text) = @_; open my $fh, ">", "$lib/$file" or die $!; print $fh $text; close $fh }
sub emit { my ($name, $body) = @_; open my $fh, '>', "$lib/$name.pm" or die $!; print $fh "package $name;\nsub new { bless {}, shift }\n$body\n1;\n"; close $fh }

# A chain of N subs, each holding the next one's answer under FAN keys.
sub chain {
    my ($n, $fan, $last) = @_;
    my $out = '';
    for my $i (0 .. $n - 1) {
        my $next = $i + 1;
        my $hold = join ', ', map { "k$_ => \$self->f$next" } 1 .. $fan;
        $out .= "sub f$i { my \$self = shift; return { $hold } }\n";
    }
    return $out . "sub f$n { my \$self = shift; return $last }\n";
}
emit('Chain2', chain(320, 2, '{ end => 1 }'));
emit('Chain3', chain(320, 3, '{ end => 1 }'));
# The same chains closing on their own first link.
emit('ChainRing2', chain(320, 2, '{ end => 1, back => $self->f0 }'));
emit('ChainRing3', chain(320, 3, '{ end => 1, back => $self->f0 }'));

# A chain of literals in one sub, at two lengths.
for my $n (40, 320) {
    my $body = "sub lit { my \$self = shift;\n    my \$v0 = { end => 1 };\n";
    $body .= "    my \$v$_ = { a => \$v@{[$_ - 1]}, b => \$v@{[$_ - 1]}, c => [ \$v@{[$_ - 1]}, \$v@{[$_ - 1]} ] };\n" for 1 .. $n;
    emit("ChainLit$n", $body . "    return \$v$n;\n}\n");
}

# A chain grown by key writes.
{
    my $body = "sub written { my \$self = shift;\n    my \$h = {};\n";
    $body .= "    \$h->" . join('', map { "{k$_}" } 1 .. $_) . " = $_;\n" for 1 .. 60;
    emit('ChainWrite', $body . "    return \$h;\n}\n");
}

# Accessors that cache into a slot of their object, and a sub that copies
# each into a hash under a slot of the same name, one branch each: whose
# slot a write is depends on what its object is, never on what it holds.
{
    my $n = 45;
    my $out = '';
    for my $i (1 .. $n) {
        my $next = $i % $n + 1;
        $out .= "sub k$i { my (\$self) = \@_; return \$self->{k$i} if exists \$self->{k$i}; if (\$self->{error}) { \$self->{k$i} = undef; return \$self->{k$i} } \$self->{k$i} = \$self->k$next; return \$self->{k$i} }\n";
    }
    $out .= "sub to_hash { my (\$self, \$p) = \@_;\n    my \$h = { k1 => \$self->k1 };\n";
    $out .= "    if (\$p->{k$_}) { \$h->{k$_} = \$self->k$_ }\n" for 1 .. $n;
    $out .= "    foreach my \$f (\@{ \$p->{fields} }) { \$h->{\$f} = \$self->k1 }\n    return \$h;\n}\n";
    emit('SlotCopies', $out);
}

# A wide diamond: W subs all holding the same W subs below them, D deep.
{
    my ($w, $d) = (12, 24);
    my $out = '';
    for my $l (0 .. $d - 1) {
        for my $i (0 .. $w - 1) {
            my $hold = join ', ', map { "k$_ => \$self->d@{[$l + 1]}_$_" } 0 .. $w - 1;
            $out .= "sub d${l}_$i { my \$self = shift; return { $hold } }\n";
        }
    }
    $out .= "sub d${d}_$_ { my \$self = shift; return { leaf => $_ } }\n" for 0 .. $w - 1;
    emit('Diamond', $out);
}

# N subs in a ring, each holding the next two.
for my $n (2, 3, 60) {
    my $out = '';
    for my $i (0 .. $n - 1) {
        my ($a, $b) = (($i + 1) % $n, ($i + 2) % $n);
        $out .= "sub r$i { my \$self = shift; return { id => $i, a => \$self->r$a, b => \$self->r$b } }\n";
    }
    emit("Ring$n", $out);
}

# A ring whose subs are all alike: one shape, however many subs spell it.
{
    my $n = 40;
    my $out = '';
    $out .= "sub s$_ { my \$self = shift; return { next => \$self->s@{[($_ + 1) % $n]}, v => 1 } }\n" for 0 .. $n - 1;
    emit('RingAlike', $out);
}

# Many unlike recursions in one union.
{
    my $n = 24;
    my $out = '';
    $out .= "sub u$_ { my \$self = shift; return { tag$_ => 1, next => \$self->u$_ } if \$self->{m}; return { tag$_ => 0 } }\n" for 0 .. $n - 1;
    $out .= "sub any { my \$self = shift;\n" . join('', map { "    return \$self->u$_ if \$self->{$_};\n" } 0 .. $n - 1) . "    return undef;\n}\n";
    $out .= "sub seqs { my \$self = shift;\n" . join('', map { "    return [ $_, \$self->seqs ] if \$self->{$_};\n" } 0 .. $n - 1) . "    return [];\n}\n";
    emit('ManyUnions', $out);
}

# N methods in a ring, each passing its two arguments on the other way round,
# and N readers of what one of them answers: a call comes back round to its
# callee passing other things, at every one of them.
for my $n (40, 320) {
    my $out = '';
    for my $i (0 .. $n - 1) {
        my $next = ($i + 1) % $n;
        $out .= "sub f$i { my (\$self, \$x, \$y) = \@_; return \$y if !\$x; return \$self->f$next(\$y, \$x) }\n";
        $out .= "sub u$i { my \$self = shift; my \$r = \$self->f$i({ k => 1 }, 1); return \$r->{k} }\n";
    }
    emit("CallRing$n", $out);
}

# One sub of N call statements: each call asks whether it ends its block,
# which must not cost a walk over the block.
{
    my $n = 12000;
    emit('ManyCalls', "sub f { return \$_[0] }\nsub body { my \$self = shift;\n" . join('', map { "    f($_);\n" } 1 .. $n) . "    return f(0);\n}\n");
}

# A file lexical shared by named subs (FHEM 49_SSCam.pm's `%owndata`): one
# sub stores decoded data under it, each of K others reads R deep parts of it
# in a loop, writes parts beside them and hands a part to a call. Any named
# sub may run before any other, so a read sees what all of them may write.
{
    my ($k, $r) = (20, 10);
    my $out = "my %own;\nsub parse { my (\$hash, \$j) = \@_;\n    \$own{TMPDA} = decode_json(\$j);\n    my \$ok = \$own{TMPDA}->{success};\n    delete \$own{TMPDA} if !\$ok;\n    return \$ok;\n}\n";
    for my $i (1 .. $k) {
        $out .= "sub h$i { my (\$hash, \$tac, \$sn) = \@_;\n    my \$i = 0;\n    while (\$own{TMPDA}->{data}{list$i}[\$i]) {\n";
        $out .= "        my \$v$_ = \$own{TMPDA}->{data}{list$i}[\$i]{f$_};\n" for 1 .. $r;
        $out .= "        \$own{SENDRECS}{\$tac}{\$sn}{f$_} = \$v$_;\n" for 1 .. 2;
        $out .= "        \$i++;\n    }\n    send_data(\$hash, \$own{SENDRECS}{\$tac});\n    delete \$own{TMPDA};\n    return \$own{TMPDA}->{data}{id$i};\n}\n";
    }
    emit('SharedLexical', $out);
}

# One variable handed to N calls with a use of it after each: every read
# past a write must find its window, its markers and its uses from the
# variable's order, not by walking each of its N facts.
for my $n (1000, 5000) {
    emit("ManyUses$n", "sub run { my (\$h) = \@_;\n" . join('', map { "    ManyUses::Ext::log_it(\$h, $_);\n    my \$v$_ = \$h->{k$_};\n" } 1 .. $n) . "    return \$h;\n}\n");
}

# A file with many of one thing, each a few lines naming others of its kind:
# finding what a name, a place or a class refers to must ask an index, not
# read every row of the file. `rows.` counts the rows read.
for my $n (200, 800) {
    my $other = sub { ($_[0] * 7) % $n };
    my $each = sub { my $line = shift; join '', map { $line->($_) } 0 .. $n - 1 };
    emit("ManySubs$n", $each->(sub { my $i = shift; my $j = $other->($i);
        "sub f$i {\n    my (\$self, %o) = \@_;\n    my \$x = \$self->{k$i} || \$o{o$i};\n    \$self->f$j(o$j => \$x);\n    return g$j(\$x);\n}\nsub g$i { my (\$v) = \@_; return \$v ? [\$v] : undef }\n" }));
    emit("ManyRedeclared$n", "sub run {\n    my (\$x) = \@_;\n" . $each->(sub { "    my \$x = g(\$x, $_[0]);\n    \$x->{k$_[0]} = 1;\n" }) . "    return \$x;\n}\n");
    emit("ManyOurs$n", $each->(sub { "package ManyOurs::P$_[0];\nour \$V = $_[0];\nsub v { return \$V }\n" }));
    emit("ManyConstants$n", $each->(sub { my $j = $other->($_[0]); "use constant C$_[0] => $_[0];\nsub c$_[0] { return C$_[0] + C$j }\n" }));
    emit("ManyAccessors$n", "use Moo;\n" . $each->(sub { "has a$_[0] => (is => 'rw', isa => 'Str', predicate => 1);\nsub u$_[0] { my \$self = shift; return \$self->a$_[0] }\n" }));
    emit("ManyEvents$n", "use Mojo::Base 'Mojo::EventEmitter';\n" . $each->(sub { my $j = $other->($_[0]); "sub s$_[0] { my \$self = shift; \$self->on(e$_[0] => sub { my (\$e, \$n) = \@_; return \$n }); \$self->emit(e$j => 1); }\n" }));
    emit_as("ManyClasses$n.php", "<?php\nnamespace App;\n" . $each->(sub { my ($i) = @_; my $j = $other->($i);
        "class C$i {\n  private \$p$i;\n  public function __construct(\$a) { \$this->p$i = \$a; }\n  public function m$i(\$x) { \$y = \$x; \$o = new C$j(\$y); \$o->m$j(\$y); return \$this->p$i; }\n}\n" }));
    emit_as("ManyPyClasses$n.py", $each->(sub { my ($i) = @_; my $j = $other->($i);
        "class C$i:\n    def __init__(self, a):\n        self.p$i = a\n    def m(self, x):\n        y = x\n        o = C$j(y)\n        o.m(y)\n        return self.p$i\n" }));
    emit_as("ManyCppClasses$n.cpp", $each->(sub { my ($i) = @_; my $j = $i ? $i - 1 : 0;
        "class C$i { union { int u$i; char c$i; }; int p$i; public: int m$i(int x) { int y = x; C$j* o = nullptr; o->m$j(y); return p$i + u$i; } };\nint f$i(int a) { int b = a; return f$j(b); }\n" }));
    # One name declared in N packages, or used in N places: "find references"
    # at each declaration must share one read of the name's uses.
    emit("OneBase$n", "package Base; sub new { bless {}, shift } sub run { 1 }\n" . $each->(sub { "package K$_[0]; our \@ISA = ('Base'); sub run { my \$s = shift; K$_[0]->new->run; return $_[0] }\n" }));
    emit("SameName$n", $each->(sub { "package K$_[0]; sub new { bless {}, shift } sub run { my \$s = shift; K$_[0]->new->run; return $_[0] }\n" }));
    emit("SameFunc$n", $each->(sub { "package K$_[0]; sub run { return $_[0] } sub go { return run(1) + K$_[0]\::run(2) }\n" }));
    emit("NoType$n", $each->(sub { "package K$_[0]; sub run { my (\$s, \$x) = \@_; \$x->run; return $_[0] }\n" }));
    emit("SameUse$n", $each->(sub { "package K$_[0]; use List::Util qw(max); sub f$_[0] { max(1, 2) }\n" }));
}

# A sub with N ways out, each for one text, written four ways, and the same
# few calls of each: a call reads the tests above the way its text takes.
for my $n (40, 320) {
    my $each = sub { my ($join, $item) = @_; join $join, map { $item->($_) } 1 .. $n };
    emit("SaidTexts$n", "sub leaves { my (\$m) = \@_;\n" . $each->('', sub { "    return { k$_[0] => 1 } if \$m eq 'k$_[0]';\n" }) . "    return 0 }\n"
        . "sub sets { my (\$m) = \@_; my \$y;\n    if (\$m eq 'k0') { \$y = 0 }\n" . $each->('', sub { "    elsif (\$m eq 'k$_[0]') { \$y = [$_[0]] }\n" }) . "    return \$y }\n"
        . "sub picks { my (\$m) = \@_; return \$m eq 'k0' ? 0\n" . $each->('', sub { "    : \$m eq 'k$_[0]' ? [$_[0]]\n" }) . "    : \$m }\n"
        . "sub any { my (\$m) = \@_; return 1 if \$m eq 'k0'" . $each->('', sub { " || \$m eq 'k$_[0]'" }) . "; return [] }\n"
        . join('', map { my $f = $_; map { "sub ${f}_$_ { my \$r = $f('$_'); return \$r->{x} }\n" } 'k0', 'k20', 'none' } qw(leaves sets picks any)));
    # Either of two tests lets a way by, and one condition holds N of them.
    emit("SaidEither$n", "sub either { my (\$m, \$n) = \@_;\n" . $each->('', sub { "    return { k$_[0] => 1 } if \$m eq 'k$_[0]' || \$n eq 'k$_[0]';\n" }) . "    return 0 }\n"
        . "sub long { my (\$m, \$n) = \@_; return 1 if (\$m eq 'k0' || \$n eq 'k0')" . $each->('', sub { " && \$_[$_[0]] eq 'k$_[0]'" }) . "; return [] }\n"
        . join('', map { my $f = $_; map { "sub ${f}_$_ { my \$r = $f('$_', 'none'); return \$r->{x} }\n" } 'k0', 'k20', 'none' } qw(either long)));
    # What `ref` gives is another value at each test.
    emit("SaidKinds$n", "sub kinds { my (\$m) = \@_;\n" . $each->('', sub { "    return { k$_[0] => 1 } if ref \$m eq 'K$_[0]';\n" }) . "    return 0 }\n"
        . join('', map { "sub kinds_$_ { my \$r = kinds('k$_'); return \$r->{x} }\n" } 0, 20));
    # Each line returns for a reference, so holds over all the lines after it.
    emit("SaidRefs$n", "sub refs { my (\$m) = \@_;\n" . $each->('', sub { "    return { k$_[0] => 1 } if ref \$m;\n" }) . "    return 0 }\n"
        . "sub refs_of { my \$r = refs({}); return \$r->{x} }\n");
}

# One list or one chain N long, of each kind a language has: which of its
# siblings a node is, what encloses it and which statements a block holds are
# the syntax tree's to answer without reading the list again. `tree.` counts
# the children listed and the steps climbed. A query document that pairs each
# item with every later one, or keeps a match open per level of a chain,
# counts nothing and dies on the wall instead.
for my $n (1000, 4000) {
    my $each = sub { my ($join, $item) = @_; join $join, map { $item->($_) } 1 .. $n };
    emit("LongPerl$n", join('',
        "sub args { my \$x = shift; f(" . $each->(', ', sub { '$x' }) . ") }\n",
        "sub refs { my \$x = shift; f(" . $each->(', ', sub { '\\$x' }) . ") }\n",
        "sub joined { my \$x = shift; my \$y = " . $each->(' . ', sub { '$x' }) . "; return \$y }\n",
        "sub leaves { my \$x = shift;\n" . $each->('', sub { "    return $_[0] if \$x;\n" }) . "}\n",
        "sub arms { my \$x = shift;\n    if (\$x == 0) { return 0 }\n" . $each->('', sub { "    elsif (\$x == $_[0]) { \$x }\n" }) . "}\n"));
    emit("LongSets$n", "sub sets { my \$x = shift; my \$y;\n    if (\$x == 0) { \$y = 0 }\n" . $each->('', sub { "    elsif (\$x == $_[0]) { \$y = $_[0] }\n" }) . "    return \$y }\n"
        . "sub counts {\n    if (\@_ == 0) { return 0 }\n" . $each->('', sub { "    elsif (\@_ == $_[0]) { return $_[0] }\n" }) . "}\n"
        . "sub leaves { local \$_ = shift; for my \$x (\@_) { local \$_ = \$x;\n    if (\$x == 0) { last }\n" . $each->('', sub { "    elsif (\$x == $_[0]) { next }\n" }) . "} }\n"
        . "sub picks { my \$x = shift; return \$x == 0 ? g(0)\n" . $each->('', sub { "    : \$x == $_[0] ? g($_[0])\n" }) . "    : g(\$x) }\n"
        . "sub tries { (my \$t0 = g(0))\n" . $each->('', sub { "    || (my \$t$_[0] = g($_[0]))\n" }) . "    || 0 }\n");
    emit("LongSections$n", $each->('', sub { "package LongSections${n}::P$_[0]; our \@ISA = ('LongSections${n}::Ext$_[0]'); sub own$_[0] { $_[0] }\n" }));
    emit_as("LongPhp$n.php", join('', "<?php\n",
        "function args(\$x) { h(" . $each->(', ', sub { 'g($x)' }) . "); }\n",
        "function params(" . $each->(', ', sub { "\$p$_[0]" }) . ") {}\n",
        "function joined(\$x) { \$s = 'a' . " . $each->(' . ', sub { '$x' }) . "; return \$s; }\n",
        "function arms(\$x) { if (\$x) {} " . $each->("\n", sub { "elseif (\$x == $_[0]) { g(\$x); }" }) . " }\n"));
    emit_as("LongPy$n.py", join('',
        "def args(x):\n    h(" . $each->(', ', sub { 'g(x)' }) . ")\n",
        "def params(" . $each->(', ', sub { "p$_[0]" }) . "):\n    pass\n",
        "def joined(x):\n    s = 1 + " . $each->(' + ', sub { 'x' }) . "\n    return s\n",
        "def summed(x):\n    s = 1 + " . $each->(' + ', sub { 'g(x)' }) . "\n    return s\n",
        "def arms(x):\n    if x == 0:\n        return 0\n" . $each->('', sub { "    elif x == $_[0]:\n        return $_[0]\n" }),
        "class Methods:\n" . $each->('', sub { "    def m$_[0](self):\n        return 1\n" }),
        $each->('', sub { "\@decorated\n" }) . "def last():\n    pass\n"));
    emit_as("LongCpp$n.cpp", join('',
        "int g(int);\nvoid args(int x) { h(" . $each->(', ', sub { 'g(x)' }) . "); }\n",
        "int joined(int x) { int s = " . $each->(' + ', sub { 'x' }) . "; return s; }\n",
        "int summed(int x) { int s = " . $each->(' + ', sub { 'g(x)' }) . "; return s; }\n",
        "int leaves(int x) {\n" . $each->('', sub { "    if (x == $_[0]) return $_[0];\n" }) . "    return 0;\n}\n"));
}

# One literal wider than a value store keeps, joined with another value by
# each of N subs: a store emptied after every join lays the literal N times.
{
    my ($k, $n) = (6000, 24);
    emit('WideLiteral', "sub base { my \$b = {\n" . join('', map { "  k$_ => { a$_ => 1, b$_ => 's', c => [1, 's'] },\n" } 1 .. $k) . "};\n    return \$b;\n}\n"
        . join('', map { "sub u$_ { my (\$c) = \@_; my \$r = \$c ? base() : { y => 1 }; return \$r; }\n" } 1 .. $n));
}

# What a call or an escape hands out is opened at every later read, so each of
# these grows with the square of N where a read opens or lays one at a time
# what the reads before it did already. Two sizes of each, so its rows bound
# the growth as well as the work.
for my $n (40, 160) {
    my $chain = sub { join '->', '$s', map { "a$_(" . $_[0]->($_) . ')' } 0 .. $n - 1 };
    # A chain of N calls handed the same two parts, two parts in turn, and
    # two keys of a hash that no other call is handed.
    emit("ChainSame$n", "sub r { my \$s = shift; return " . $chain->(sub { '$_[0], $_[1]' }) . "; }\n");
    emit("ChainTurn$n", "sub r { my \$s = shift; return " . $chain->(sub { '$_[' . $_[0] % 2 . ']' }) . "; }\n");
    emit("ChainKeys$n", "sub r { my \$s = shift; my (\$h) = \@_; return " . $chain->(sub { "\$h->{k$_[0]}, \$h->{k@{[$_[0] * 7 % $n]}}" }) . "; }\n");
    # N lines, each storing what an unknown sub makes of two keys of one hash.
    emit("StoredCalls$n", "sub r { my \$s = shift; my (\$h) = \@_;\n" . join('', map { "    \$h->{r$_} = StoredCalls::Ext::fmt(\$h->{k$_}, \$h->{k@{[$_ * 7 % $n]}});\n" } 0 .. $n - 1) . "    return \$h; }\n");
}

# A hash of N objects, each of a class of its own, read in a loop: the join
# of all their classes, which must ask what stands above each once and never
# about two at a time.
for my $n (64, 512) {
    emit("JoinedClasses$n", "sub run { my (\$self) = \@_;\n    my \$h = {\n" . join('', map { "        k$_ => JoinedClasses::Kid$_->new,\n" } 1 .. $n) . "    };\n    for my \$o (values %\$h) { \$o->go }\n    return \$h;\n}\n");
}

# One table of N entries as a file's own literal, the way a generated API
# description is written. A reader that keeps something per entry about the
# literal the entry is in holds N times N.
for my $n (750, 3000) {
    my $table = sub {
        my ($open, $close) = @_;
        join '', map { "  's$_' => $open 'type' => 'structure', 'members' => $open 'A$_' => $open 'shape' => 'S$_' $close, 'B$_' => $open 'shape' => 'T$_', 'in' => 'x' $close $close $close,\n" } 1 .. $n;
    };
    emit("FileTable$n", 'our $table = {' . "\n" . $table->('{', '}') . "};\n");
    emit_as("FileTablePhp$n.php", "<?php\nreturn [\n" . $table->('[', ']') . "];\n");
}
for my $n (16, 128) {
    # One file that declares N packages (Camelcade's `_Deparsed_XSubs.pm`
    # declares about a thousand), each with a parent and a sub of its own and
    # one every package has.
    emit("ManyPackages$n", join('', map { "package ManyPackages::P$_; our \@ISA = ('ManyPackages::Ext$_'); sub own$_ { $_ } sub new { bless {}, shift }\n" } 0 .. $n - 1));
}
for my $n (16, 128) {
    # One package filled by N files, each calling into the next (FHEM's
    # `main`, 534 files).
    mkdir "$lib/OnePackage$n" or die $!;
    for my $i (0 .. $n - 1) {
        open my $fh, '>', "$lib/OnePackage$n/m$i.pm" or die $!;
        print $fh "package main;\n", (map { "sub m${i}_$_ { m@{[($i + 1) % $n]}_$_() }\n" } 1 .. 10), "1;\n";
    }
}

# One condition of N tests: of N variables, of one again and again, of one for
# N classes, and of N fields of one object. A test holds over all of the condition past it, so
# saying so once per later test holds N times N.
for my $n (100, 800) {
    my $tests = sub { my ($join, $test) = @_; join $join, map { $test->($_) } 1 .. $n };
    my $vars = join ', ', map { "v$_" } 1 .. $n;
    my %php = (vars => sub { "\$v$_[0] instanceof A" }, same => sub { '$x instanceof A' }, classes => sub { "\$x instanceof C$_[0]" }, fields => sub { "\$x->f$_[0] instanceof A" });
    my %python = (vars => sub { "isinstance(v$_[0], A)" }, same => sub { 'isinstance(x, A)' }, classes => sub { "isinstance(x, C$_[0])" }, fields => sub { "isinstance(x.f$_[0], A)" });
    for my $kind (sort keys %php) {
        emit_as("LongAnd\u${kind}Php$n.php", "<?php\nclass A {}\nfunction all(\$x, " . ($vars =~ s/v/\$v/gr) . ") {\n    if ("
            . $tests->(' && ', $php{$kind}) . ") { return 1; }\n    if (" . $tests->(' || ', sub { '!(' . $php{$kind}->(@_) . ')' }) . ") { return 2; }\n    return 3;\n}\n");
        emit_as("LongAnd\u${kind}Py$n.py", "class A:\n    pass\ndef every(x, $vars):\n    if "
            . $tests->(' and ', $python{$kind}) . ":\n        return 1\n    if " . $tests->(' or ', sub { 'not ' . $python{$kind}->(@_) }) . ":\n        return 2\n    return 3\n");
    }
}

# One chain of N calls. The receiver of each call is the whole chain before
# it, so a call that keeps its receiver's text holds N times N.
for my $n (1000, 4000) {
    my $calls = join '', map { "\n    ->where('col$_', 'value$_')" } 1 .. $n;
    emit_as("LongChainPhp$n.php", "<?php\nfunction build(\$q) {\n    return \$q$calls;\n}\n");
}

# N modules in a directory that N scripts name with `use lib`: the directory
# becomes known once, and its modules are looked at again once, not per script.
{
    my $n = 250;
    mkdir $_ or die $! for "$lib/LibRoot", "$lib/LibRoot/old";
    for my $i (1 .. $n) {
        my %files = ("old/M$i.pm" => "package M$i;\nsub f { $i }\n1;\n", "s$i.pl" => "use lib 'lib/old';\nuse M$i;\nM${i}::f();\n");
        for my $file (sort keys %files) {
            open my $fh, '>', "$lib/LibRoot/$file" or die $!;
            print $fh $files{$file};
        }
    }
}

# A field N methods write, read in another file by N calls that each pass an
# object of a class of their own: what the field holds is one question, not one
# for each thing passed.
for my $n (16, 64) {
    mkdir "$lib/FieldReads$n" or die $!;
    my %files = (
        'Item.pm' => "package Item;\nsub new { my (\$c, \$n) = \@_; return bless { n => \$n }, \$c }\nsub part { my (\$s) = \@_; return \$s }\n1;\n",
        'Box.pm' => "package Box;\nsub new { return bless {}, shift }\n" . join('', map { "sub w$_ { my (\$s) = \@_; \$s->{k} = Item->new($_)->part; return }\n" } 1 .. $n) . "sub get { my (\$s, \$x) = \@_; return \$s->{k} }\n1;\n",
        'calls.pl' => "use Box;\nuse Item;\n" . join('', map { "package A$_;\nsub new { return bless {}, shift }\n" } 1 .. $n) . "package main;\nmy \$b = Box->new;\n" . join('', map { "my \$v$_ = \$b->get(A$_->new);\n\$v$_->part;\n" } 1 .. $n),
    );
    for my $file (sort keys %files) {
        open my $fh, '>', "$lib/FieldReads$n/$file" or die $!;
        print $fh $files{$file};
    }
}

# N labels in one sub, each jumped to, over N variables written past one of
# them: a join at every label for every variable is N times N.
for my $n (100, 400) {
    emit("Labels$n", "sub run {\n    my (\$c) = \@_;\n" . join('', map { "    my \$v$_ = $_;\n" } 0 .. $n - 1) . join('', map { "    L$_: \$v$_ = Labels->new if \$c == $_;\n    goto L$_ if \$c > $_;\n" } 0 .. $n - 1) . "    return \$v0;\n}\n");
}

# A hash one sub keeps between calls, each of its N keys written from
# another: what the last call left is read by every one of them.
for my $n (50, 200) {
    emit("KeptKeys$n", "use feature 'state';\nsub run {\n    my (\$c) = \@_;\n    state \$s;\n" . join('', map { "    \$s->{k$_} = \$s->{k@{[$_ * 7 % $n]}} if \$c == $_;\n" } 0 .. $n - 1) . "    return \$s;\n}\n");
}

# One hash handed along N calls, each passing another string, to a sub that
# writes keys nobody can name; and to one that calls itself. What a call
# passes holds what every call before it wrote, once per key.
for my $n (16, 64) {
    my $along = sub { my ($sub) = @_; "sub ${sub}_all {\n    my \$map;\n" . join('', map { "    \$map = $sub(\$map, 'dev$_');\n" } 0 .. $n - 1) . "    \$map->{done} = 1;\n    return \$map;\n}\n" };
    my $writes = "    my (\$map, \$dev) = \@_;\n    \$map->{\$k} = 'up';\n    \$map->{\$k . '_rx'} = \$rx;\n    \$map->{\$k . '_tx'} = \$tx;\n";
    emit("HandedAlong$n", "our (\$k, \$rx, \$tx);\nsub net {\n$writes    return \$map;\n}\nsub again {\n$writes    \$map = again(\$map, 'more') if \$dev;\n    return \$map;\n}\n" . $along->('net') . $along->('again'));
}

# N elements of one array, each taken out by index, written where a test
# holds, and read again; and N pushed onto a list of known length, each read
# after its push. Every read is of one element, whatever stands beside it.
# Then the same writes past N elements all taken out first, and writes to a
# list of N given only where a test holds, held by reference, and to lists
# with a second name.
for my $n (32, 256) {
    emit_as("Elements$n.pm", "package Elements;\nuse strict;\nuse warnings;\nsub new { my \$c = shift; return bless {}, \$c }\nsub bar { return 1 }\nsub all { my (\$self, \@k) = \@_;\n    my \@l;\n"
        . join('', map { "    \$self->bar(\$k[$_]);\n    if (\$self->{on}) { \$k[$_] = Elements->new; }\n    \$k[$_]->bar;\n    push \@l, Elements->new;\n    \$l[@{[$_ - 1]}]->bar;\n" } 1 .. $n)
        . "    return 1;\n}\nsub first { my (\$self, \@k) = \@_;\n"
        . join('', map { "    \$self->bar(\$k[$_]);\n" } 1 .. $n)
        . join('', map { "    if (\$self->{on}) { \$k[$_] = Elements->new; }\n    \$k[$_]->bar;\n" } 1 .. $n)
        . "    return 1;\n}\nsub given { my (\$self) = \@_;\n    my \$k;\n    if (\$self->{on}) { \$k = [" . join(', ', (1) x ($n + 1)) . "]; }\n"
        . join('', map { "    \$k->[$_] = Elements->new;\n    \$k->[$_]->bar;\n" } 1 .. $n)
        . "    return 1;\n}\nsub named { my (\$self, \$z) = \@_;\n    my \$k = \$z;\n"
        . join('', map { "    \$k->[$_] = Elements->new;\n    \$k->[$_]->bar;\n" } 1 .. $n)
        . "    return 1;\n}\n1;\n");
    # The same under a slot of the object, which holds what every index write
    # of the file leaves there, and under one place of a slot's list.
    emit("SlotElements$n", "sub bar { return 1 }\nsub all { my (\$self) = \@_;\n    my \$l = \$self->{l};\n"
        . join('', map { "    \$l->[$_] = SlotElements$n->new;\n    \$l->[$_]->bar;\n" } 1 .. $n)
        . "    return 1;\n}\nsub keys { my (\$self) = \@_;\n"
        . join('', map { "    \$self->{rows}->[0]{k$_} = SlotElements$n->new;\n" } 1 .. $n)
        . "    \$self->{rows}->[0]{k1}->bar;\n    return 1;\n}\n");
    emit_as("ElementsPhp$n.php", "<?php\nclass A {\n    public function bar() { return 1; }\n}\nfunction all() {\n    \$k = [];\n"
        . join('', map { "    \$k[] = new A();\n    \$k[@{[$_ - 1]}]->bar();\n" } 1 .. $n)
        . "    return 1;\n}\n");
}

# N keys of one hash, each written where a test holds: in a loop, and in a
# sub that calls itself with the hash, as a function and as a method. Each
# line adds a key to a hash that holds all the ones before it, and `asked`
# reads the whole. (A hash of a few dozen keys is one list, so the loop is
# told of past that.)
for my $n (160, 640) {
    emit("LoopedKeys$n", "sub run {\n    my (\$c) = \@_;\n    my \$h = {};\n    while (\$c--) {\n"
        . join('', map { "        \$h->{k$_} = $_ if \$c == $_;\n" } 0 .. $n - 1) . "    }\n    return \$h;\n}\nsub asked { return run(\$_[0])->go }\n");
}
for my $n (40, 160) {
    my $given = "    \$h = { k => 1 } unless \$h;\n";
    emit("PassedKeys$n", "sub f {\n    my (\$h, \$c) = \@_;\n$given"
        . join('', map { "    \$h->{k} = { a$_ => f(\$h, $_) } if \$c == $_;\n" } 0 .. $n - 1) . "    return \$h->{k};\n}\nsub asked { return f(\$_[0])->go }\n");
    emit("MethodKeys$n", "sub f {\n    my (\$self, \$h, \$c) = \@_;\n$given"
        . join('', map { "    \$h->{k} = { a$_ => \$self->f(\$h, $_) } if \$c == $_;\n" } 0 .. $n - 1) . "    return \$h->{k};\n}\nsub asked { return \$_[0]->f->go }\n");
}

# N pieces that each give every input of the checks something to look at
# (`docs/adr/checks-declare-inputs.md`).
for my $n (8, 32) {
    my $body = "use strict;\nuse warnings;\nuse NotInstalled;\nsub go { return 1 }\nsub pairs { return (1, 2) }\n";
    for my $i (1 .. $n) {
        $body .= <<"PIECE" =~ s/__N__/Checks$n/gr;
sub f$i {
    my (\$id, \$given) = \@_;
    my \$x = \$id ? __N__->new : undef;
    \$x->go;
    my \$y = __N__->new;
    \$y->go if defined \$h;
    \$y->isa('__N__s');
    my \$h = { a => 1 };
    \$h->{b};
    \$y->go(a => pairs(), b => 1);
    \$given->enqueue('job');
    \$undeclared$i = brought$i();
    wants$i(\$y, \$h);
}
sub wants$i { my (\$o, \$l) = \@_; return \$l->[0] + \$o->go }
sub twice$i { return 1 }
sub twice$i { return 2 }
PIECE
    }
    for my $i (1 .. $n) {
        $body .= <<"PIECE";
package Parent$i;
sub new { return bless {}, shift }
sub run { my (\$self) = \@_; return \$self->make->go }
sub make { return Parent$i->new }
sub go { return 1 }
sub blessed { return 1 }
package Child$i;
our \@ISA = ('Parent$i');
use Scalar::Util qw(blessed);
sub make { return undef }
package Role$i;
use Role::Tiny;
requires 'need';
package Taker$i;
use Role::Tiny::With;
with 'Role$i';
PIECE
    }
    emit("Checks$n", $body);
}

# The same for the inputs of the C++ and the PHP checks.
for my $n (16, 64) {
    emit_as("ChecksCpp$n.cpp", "struct W { int v; void use(); };\nvoid sink(W);\n"
        . join('', map { "void f$_(W* p, W** q) {\n    W x;\n    p.use();\n    q->use();\n    sink(std::move(x));\n    x.use();\n}\n" } 1 .. $n));
    emit_as("ChecksPhp$n.php", "<?php\nnamespace App;\n"
        . join('', map { "class Point$_ { public readonly int \$x; }\nfunction f$_(Point$_ \$p, \\Other\\Point$_ \$q) { \$p->x = 1; \$q->go(); }\n" } 1 .. $n));
}

# One global that N functions read, each naming its type in a comment or
# handing it to a call: neither stores to it, so no function waits on what
# another says.
for my $n (32, 128) {
    my $all = "<?php\nclass Q { public function a() { return 1; } }\nfunction g(\$x) { return \$x; }\n";
    emit_as("SharedGlobalSaidPhp$n.php", $all . join('', map { "/** \@global Q \$q */\nfunction f$_() {\n    global \$q;\n    return \$q->a();\n}\n" } 1 .. $n));
    emit_as("SharedGlobalPassedPhp$n.php", $all . join('', map { "function f$_() {\n    global \$q;\n    g(\$q);\n    return \$q->a();\n}\n" } 1 .. $n));
}
