#!/usr/bin/env perl
# Measures a Perl language server against Camelcade's IntelliJ test data.
#
#   perl scripts/camelcade/lsp-gaps.pl [--camelcade ../Perl5-IDEA] [--server 'perl-lsp']
#                          [--set resolve,references,completion,hover,rename,signature] [--only NAME] [--limit N]
#                          [--report camelcade.md] [--timeout SECONDS] [--settle SECONDS]
#                          [--fresh] [--verbose]
#
# --settle waits, after the first diagnostics and at most that long, until no work-done progress the
# server began is still open (perl-lsp reports its workspace index so) and the server process has
# used no CPU for 0.3 s (Linux /proc; elsewhere it waits the full time): perl-lsp resolves `use`d
# modules in the background and announces nothing when done.
# --fresh starts the servers anew, in an empty workspace, for each fixture: one server for the whole run
# is still loading the modules earlier fixtures `use` when a later one is asked, so a fixture's score
# depends on the ones before it. For perl-lsp use --fresh --settle 12.
# --only keeps fixtures whose name contains the text. --verbose prints the server log and every
# answer. Needs the Camelcade IntelliJ repository checked out next to this one (or --camelcade).
#
# Sets (fixture directory → LSP request):
#   resolve     plugin/src/test/resources/resolve/perl           → textDocument/definition
#   completion  plugin/src/test/resources/completion/perl        → textDocument/completion
#   hover       plugin/src/test/resources/documentation/perl/quickdoc → textDocument/hover
#   references  resolve/perl again, inverted: every reference that IntelliJ resolves to the same
#               target in the same file must be among textDocument/references asked at one of them
#   rename      plugin/src/test/resources/rename/perl            → textDocument/rename, applied to the
#               file and compared with IntelliJ's text after the rename, line by line
#   signature   plugin/src/test/resources/parameterInfo          → textDocument/signatureHelp at each
#               caret: the parameter count and the active parameter of IntelliJ's parameter info
#               (with definitions.pl in the workspace), and the builtins it shows parameter info for
#
# Each fixture X.code is written to a temporary workspace as X.pl, opened, and queried
# once the server has published its first diagnostics (PerlNavigator builds its symbol
# table during that first compile and answers nothing before).
use v5.36;
use utf8;
use autodie qw(open close);
use File::Path ();
use File::Temp qw(tempdir);
use File::Spec;
use File::Basename qw(basename);
use Getopt::Long;
use IO::Select;
use POSIX ();
use IPC::Open3;
use JSON::PP;
use Symbol qw(gensym);
use Time::HiRes qw(time);

my %opt = (
    camelcade => '../Perl5-IDEA',
    server    => [],
    set       => 'resolve,references,completion,hover,rename,signature',
    timeout   => 30,
    settle    => 0,
);
GetOptions(\%opt, 'camelcade=s', 'server=s@', 'set=s', 'only=s', 'limit=i', 'report=s',
    'timeout=i', 'settle=f', 'fresh!', 'verbose!')
    or die "usage: see the header of $0\n";

my $res = "$opt{camelcade}/plugin/src/test/resources";
-d $res or die "no Camelcade test resources at $res\n";
my %sets = (
    resolve    => { dir => "$res/resolve/perl",                run => \&run_resolve },
    references => { dir => "$res/resolve/perl",                run => \&run_references },
    completion => { dir => "$res/completion/perl",             run => \&run_completion },
    hover      => { dir => "$res/documentation/perl/quickdoc", run => \&run_hover },
    rename     => { dir => "$res/rename/perl",                 run => \&run_rename,
                    extra => { brokenTemplate => ['TestFirst.pm'] } },
    signature  => { dir => "$res/parameterInfo",               run => \&run_signature,
                    extra => { '*' => ['definitions.pl'] }, fixtures => \&signature_fixtures },
);
my @wanted = split /,/, $opt{set};
$sets{$_} or die "unknown set '$_'\n" for @wanted;

my $json = JSON::PP->new->utf8->canonical;
@{ $opt{server} } = ('perl-lsp') unless @{ $opt{server} };

# The servers, started in a new empty workspace. Each start gets its own
# directory holding the workspace and a cache home (`XDG_CACHE_HOME`), so a
# server's per-workspace cache never lands in the user's `~/.cache`; the
# directory goes when the servers stop (`stop_servers`).
# `@extra` are files the fixture's test copies into the project, written to the workspace before
# the servers start so they index them.
my $run_dir;
sub start_servers(@extra) {
    $run_dir = tempdir('lsp-gaps-XXXX', TMPDIR => 1, CLEANUP => 1);
    my ($ws, $cache) = ("$run_dir/ws", "$run_dir/cache");
    mkdir $_ or die "$_: $!\n" for $ws, $cache;
    for my $file (@extra) {
        open my $fh, '>:utf8', "$ws/" . basename($file);
        print $fh slurp($file);
        close $fh;
    }
    local $ENV{XDG_CACHE_HOME} = $cache;
    my @servers = map { Lsp->new($_, $ws, $json, $opt{verbose}) } @{ $opt{server} };
    return @servers == 1 ? $servers[0] : Multi->new(@servers);
}
sub stop_servers($lsp) {
    $lsp->shutdown;
    File::Path::remove_tree($run_dir);
}
my $lsp = start_servers();

# A set's fixtures as [name, text with <caret>, expected]: X.code and X.pl.txt (or X.txt) by default.
sub code_fixtures($dir) {
    opendir my $dh, $dir or die "$dir: $!";
    my @out;
    for my $code (sort grep { /\.code\z/ } readdir $dh) {
        (my $base = $code) =~ s/\.code\z//;
        my ($expected) = grep { -f } map {"$dir/$base$_"} '.pl.txt', '.txt';
        push @out, [ $base, slurp("$dir/$code"), slurp($expected) ] if $expected;
    }
    return @out;
}

my %summary;
my @details;
my $fixtures_run = 0;
my $extra_now = '';
for my $set (@wanted) {
    my $dir = $sets{$set}{dir};
    my @fixtures = ($sets{$set}{fixtures} // \&code_fixtures)->($dir);
    @fixtures = grep { $_->[0] =~ /\Q$opt{only}\E/ } @fixtures if defined $opt{only};
    splice @fixtures, $opt{limit} if $opt{limit} && @fixtures > $opt{limit};
    for my $fixture (@fixtures) {
        my ($base, $text, $expected) = @$fixture;
        my $extra = $sets{$set}{extra} // {};
        my @extra = map {"$dir/$_"} @{ $extra->{$base} // $extra->{'*'} // [] };
        if (($opt{fresh} && $fixtures_run++) || join(',', @extra) ne $extra_now) {
            stop_servers($lsp);
            $lsp = start_servers(@extra);
            $extra_now = join ',', @extra;
        }
        my $r = $sets{$set}{run}->($base, $text, $expected);
        next unless $r;
        $r->{set} = $set;
        $r->{name} = $base;
        push @details, $r;
        my $s = $summary{$set} //= {};
        $s->{$_} += $r->{$_} // 0 for qw(fixtures expected hit extra external external_hit);
        $s->{half}++ if $r->{expected} && 2 * $r->{hit} >= $r->{expected};
        $s->{scored}++ if $r->{expected};
        printf STDERR "%-10s %-45s %s\n", $set, $base, line_for($r);
    }
}
stop_servers($lsp);

my $report = render(\%summary, \@details);
if ($opt{report}) {
    open my $fh, '>:utf8', $opt{report};
    print $fh $report;
    close $fh;
    say STDERR "report written to $opt{report}";
} else {
    binmode STDOUT, ':utf8';
    print $report;
}
exit 0;

# ---------------------------------------------------------------- sets

# resolve/perl/X.pl.txt: blocks of
#   PerlSubReference at (242,253); text in range: 'ALONECONST1' => 1 results:
#   \t<element> ... at 32 in constant.pl
sub resolve_refs($expected) {
    my @refs;
    for my $block (split /\n\n+/, $expected) {
        my ($kind, $s, $e, $word, $n) =
            $block =~ /^(\w+) at \((\d+),(\d+)\); text in range: '(.*)' => (\d+) results:/
            or next;
        my @targets;
        for my $line (grep {/^\t/} split /\n/, $block) {
            my @at = $line =~ /\bat (\d+) in (\S+)/g or next;
            push @targets, { offset => $at[-2], file => $at[-1] };
        }
        push @refs, { kind => $kind, start => $s, end => $e, word => $word, targets => \@targets };
    }
    return @refs;
}

sub run_resolve($base, $text, $expected) {
    my @refs = resolve_refs($expected);
    return unless @refs;
    my $doc = $lsp->open("$base.pl", $text);
    my %r = (fixtures => 1, expected => 0, hit => 0, extra => 0, external => 0, external_hit => 0,
        misses => []);
    for my $ref (@refs) {
        my $mid = int(($ref->{start} + $ref->{end}) / 2);
        my $got = $lsp->request('textDocument/definition',
            { textDocument => { uri => $doc->{uri} }, position => $doc->position($mid) });
        warn "  definition @ " . JSON::PP->new->canonical->encode($doc->position($mid)) . " -> " . JSON::PP->new->canonical->encode($got) . "\n" if $opt{verbose};
        my @locs = !defined $got ? () : ref $got eq 'ARRAY' ? @$got : ($got);
        @locs = map { $_->{targetUri} ? { uri => $_->{targetUri}, range => $_->{targetSelectionRange} } : $_ } @locs;
        my @targets = @{ $ref->{targets} };
        if (!@targets) {
            $r{extra}++ if @locs;
            next;
        }
        my @local = grep { $_->{file} eq "$base.pl" } @targets;
        if (!@local) {
            # Target in a Camelcade test library or the Perl distribution: count separately,
            # a hit is any answer at all.
            $r{external}++;
            $r{external_hit}++ if @locs;
            next;
        }
        $r{expected}++;
        $r{by}{ $ref->{kind} }[0]++;
        my %want = map { $doc->line_of($_->{offset}) => 1 } @local;
        if (grep { $_->{uri} eq $doc->{uri} && $want{ $_->{range}{start}{line} } } @locs) {
            $r{hit}++;
            $r{by}{ $ref->{kind} }[1]++;
        } else {
            my $w = length $ref->{word} > 40 ? substr($ref->{word}, 0, 37) . '…' : $ref->{word};
            push @{ $r{misses} }, "$ref->{kind} '$w' at $ref->{start}";
        }
    }
    $lsp->close($doc);
    return \%r;
}

# Groups the resolve references by their single in-file target; asks `references` at the first
# usage of each group with two or more usages and expects every usage of the group back.
sub run_references($base, $text, $expected) {
    my %group;
    for my $ref (resolve_refs($expected)) {
        my @t = @{ $ref->{targets} };
        next unless @t == 1 && $t[0]{file} eq "$base.pl";
        next if $ref->{kind} eq 'PerlHeredocReference';
        push @{ $group{"$ref->{kind}\@$t[0]{offset}"} }, $ref;
    }
    my @groups = grep { @$_ > 1 } map { $group{$_} } sort keys %group;
    return unless @groups;
    my $doc = $lsp->open("$base.pl", $text);
    my %r = (fixtures => 1, expected => 0, hit => 0, extra => 0, misses => []);
    for my $g (@groups) {
        my $first = $g->[0];
        my $got = $lsp->request('textDocument/references', {
            textDocument => { uri => $doc->{uri} },
            position     => $doc->position(int(($first->{start} + $first->{end}) / 2)),
            context      => { includeDeclaration => JSON::PP::true },
        });
        my @locs = grep { $_->{uri} eq $doc->{uri} } @{ $got // [] };
        (my $kind = $first->{kind}) =~ s/^Perl|Reference$//g;
        for my $ref (@$g) {
            my ($s, $e) = map { $doc->position($_) } @$ref{qw(start end)};
            $r{expected}++;
            $r{by}{$kind}[0]++;
            my $found = grep {
                my $rs = $_->{range}{start};
                $rs->{line} == $s->{line} && $rs->{character} >= $s->{character} - 1
                    && $rs->{character} <= $e->{character}
            } @locs;
            if ($found) {
                $r{hit}++;
                $r{by}{$kind}[1]++;
            } else {
                push @{ $r{misses} }, "$first->{kind} '$ref->{word}' at $ref->{start}";
            }
        }
    }
    $lsp->close($doc);
    splice @{ $r{misses} }, 8, @{ $r{misses} } - 8, '…' if @{ $r{misses} } > 9;
    return \%r;
}

# completion/perl/X.pl.txt: entries "Text: NAME; Tail: …" each followed by "\tLookups: A, B".
sub run_completion($base, $text, $expected) {
    my (@want, %seen);
    for my $line (split /\n/, $expected) {
        next unless $line =~ /^\tLookups: (.+)/;
        my @alt = split /, /, $1;
        push @want, \@alt unless $seen{$alt[0]}++;
    }
    my $caret = index $text, '<caret>';
    return if $caret < 0;
    $text =~ s/<caret>//;
    my $ctx = caret_context(substr $text, 0, $caret);
    # IntelliJ's lists hold everything its fuzzy matcher accepts; an LSP client filters by
    # the typed prefix, so only items starting with it count.
    if ((substr $text, 0, $caret) =~ /(\w+)\z/) {
        my $prefix = $1;
        @want = grep { grep { /^[\$\@%&*]?\Q$prefix\E/i } @$_ } @want;
    }
    my $doc = $lsp->open("$base.pl", $text);
    my $got = $lsp->request('textDocument/completion',
        { textDocument => { uri => $doc->{uri} }, position => $doc->position($caret) });
    $lsp->close($doc);
    my @items = !defined $got ? () : ref $got eq 'ARRAY' ? @$got : @{ $got->{items} // [] };
    warn "  completion labels: " . join(" ", map { $_->{label} } @items) . "\n" if $opt{verbose};
    my %have;
    for my $item (@items) {
        for my $t (grep {defined} @$item{qw(label insertText filterText)}) {
            # PerlNavigator labels methods with their receiver ("$obj->frobnicate") and
            # variables with their sigil; Camelcade's lookups are the bare name.
            $have{$t}++;
            (my $bare = $t) =~ s/^.*->//;
            $bare =~ s/^[\$\@%&*]//;
            $have{$bare}++;
            # An element form ($array[, $hash{) is the name with IntelliJ's tail ([] / {}).
            $have{$1}++ if $bare =~ /^(.+?)(?:\[\]?|\{\}?)\z/;
            $have{$1}++ if $bare =~ /::(\w+)\z/;
        }
    }
    my @miss = map { $_->[0] } grep { !grep { $have{$_} } @$_ } @want;
    my %r = (fixtures => 1, expected => scalar @want, hit => @want - @miss,
        extra => (@want ? 0 : scalar @items), misses => [ @miss > 8 ? (@miss[0..7], '…') : @miss ],
        context => $ctx);
    $r{by}{$ctx} = [ 1, (@want && 2 * $r{hit} >= @want) ? 1 : 0 ] if @want;
    return \%r;
}

# What is typed before the caret, as the kind of completion asked for.
sub caret_context($before) {
    my ($line) = $before =~ /([^\n]*)\z/;
    return 'method, empty (->)'         if $line =~ /->\s*\z/;
    return 'method, prefix (->name)'    if $line =~ /->\s*\w+\z/;
    return 'qualified (Pkg::)'          if $line =~ /\w::\w*\z/;
    return 'variable, sigil only'       if $line =~ /[\$\@%]\{?\z/;
    return 'variable, prefix ($name)'   if $line =~ /[\$\@%]\{?\^?\w+\z/;
    return 'hash key / string'          if $line =~ /[{'"]\s*\w*\z/;
    return 'bareword prefix'            if $line =~ /\b\w+\z/;
    return 'empty (nothing typed)';
}

# documentation/perl/quickdoc/X.txt: the HTML IntelliJ shows; empty when there is no doc.
sub run_hover($base, $text, $expected) {
    my $caret = index $text, '<caret>';
    return if $caret < 0;
    $text =~ s/<caret>//;
    my $doc = $lsp->open("$base.pl", $text);
    my $got = $lsp->request('textDocument/hover',
        { textDocument => { uri => $doc->{uri} }, position => $doc->position($caret) });
    $lsp->close($doc);
    my $answered = $got && hover_text($got->{contents}) =~ /\S/;
    my $want = $expected =~ /\S/ && $expected !~ /^No documentation found/;
    return {
        fixtures => 1, expected => $want ? 1 : 0, hit => ($want && $answered) ? 1 : 0,
        extra => (!$want && $answered) ? 1 : 0,
        misses => ($want && !$answered) ? ['no hover'] : [],
    };
}

sub hover_text($c) {
    return '' unless defined $c;
    return $c unless ref $c;
    return join "\n", map { hover_text($_) } @$c if ref $c eq 'ARRAY';
    return $c->{value} // '';
}

# rename/perl/X.pl.txt: the file after IntelliJ renamed the element at the caret to NewName
# (four tests name another). Scored by line: each line the rename changes is expected, a line
# changed that should not be is extra. A line that is one of Camelcade's own annotation comments
# (`#@type $x Foo`, `#@inject`) is not expected of a Perl server: it is counted apart.
my %rename_to = (packageName => 'Foo::Bar::Moo', multiPackage => 'Foo::Bar::Boo',
    packageRanges => 'Some::Other::Package', brokenTemplate => 'some_new_name');

sub run_rename($base, $text, $expected) {
    my $caret = index $text, '<caret>';
    return if $caret < 0;
    $text =~ s/<caret>//;
    my $doc = $lsp->open("$base.pl", $text);
    my $edit = $lsp->request('textDocument/rename', { textDocument => { uri => $doc->{uri} },
        position => $doc->position($caret), newName => $rename_to{$base} // 'NewName' });
    $lsp->close($doc);
    my $got = defined $edit ? apply_edits($doc, $edit) : $text;
    s/\s+\z// for $text, $expected, $got;
    my @o = split /\n/, $text, -1;
    my @e = split /\n/, $expected, -1;
    my @g = split /\n/, $got, -1;
    my %r = (fixtures => 1, expected => 0, hit => 0, extra => 0, misses => []);
    if (@o == @e && @e == @g) {
        for my $i (0 .. $#e) {
            if ($e[$i] ne $o[$i] && $e[$i] =~ /^\s*#@\w/) {
                $r{annotations}++;
            } elsif ($e[$i] ne $o[$i]) {
                $r{expected}++;
                if ($g[$i] eq $e[$i]) { $r{hit}++ } else { push @{ $r{misses} }, 'line ' . ($i + 1) }
            } elsif ($g[$i] ne $e[$i]) {
                $r{extra}++;
            }
        }
    } else {
        @r{qw(expected hit)} = (1, $got eq $expected ? 1 : 0);
        push @{ $r{misses} }, 'whole file' unless $r{hit};
    }
    $r{misses} = ['no rename'] if !defined $edit && $r{expected};
    push @{ $r{misses} }, "($r{annotations} annotation line" . ($r{annotations} > 1 ? 's' : '') . ')' if $r{annotations};
    splice @{ $r{misses} }, 8, @{ $r{misses} } - 8, '…' if @{ $r{misses} } > 8;
    return \%r;
}

# The text edits of a WorkspaceEdit, as [uri, [TextEdit...]].
sub edit_changes($edit) {
    my @out = map { [ $_, $edit->{changes}{$_} ] } sort keys %{ $edit->{changes} // {} };
    for my $dc (@{ $edit->{documentChanges} // [] }) {
        push @out, [ $dc->{textDocument}{uri}, $dc->{edits} ] if $dc->{textDocument} && $dc->{edits};
    }
    return @out;
}

sub apply_edits($doc, $edit) {
    my @edits = map { @{ $_->[1] } } grep { $_->[0] eq $doc->{uri} } edit_changes($edit);
    my $text = $doc->{text};
    for my $e (sort { $b->[0] <=> $a->[0] }
        map { [ $doc->offset($_->{range}{start}), $doc->offset($_->{range}{end}), $_->{newText} ] } @edits) {
        substr($text, $e->[0], $e->[1] - $e->[0]) = $e->[2];
    }
    return $text;
}

# parameterInfo: X.code with one or more carets, and X.pl.txt with a block per caret, apart by
# a `----------` line: the code with that caret, then the parameters IntelliJ shows
# (`$var, <undef>, $othervar`, the active one in <>), or nothing. The builtins come as
# builtInLeftward/NAME.pl.txt, the code `NAME(<caret>);` on its first line; only those with
# parameter info are taken (26 of 210; builtInRightward has none).
sub signature_fixtures($dir) {
    my @out = code_fixtures($dir);
    opendir my $dh, "$dir/builtInLeftward" or die "$dir/builtInLeftward: $!";
    for my $file (sort grep { /\.pl\.txt\z/ } readdir $dh) {
        my $expected = slurp("$dir/builtInLeftward/$file");
        my ($code, $hint) = split /\n/, $expected, 2;
        next unless defined $hint && $hint =~ /\S/;
        (my $name = $file) =~ s/\.pl\.txt\z//;
        push @out, [ "builtin_$name", $code, $expected ];
    }
    return @out;
}

sub run_signature($base, $text, $expected) {
    my @carets;
    while ((my $i = index $text, '<caret>') >= 0) {
        push @carets, $i;
        substr($text, $i, 7) = '';
    }
    return unless @carets;
    my @blocks = split /\n----------\n/, $expected;
    my %r = (fixtures => 1, expected => 0, hit => 0, extra => 0, misses => []);
    my $doc = $lsp->open("$base.pl", $text);
    for my $k (0 .. $#carets) {
        my $code = substr($text, 0, $carets[$k]) . '<caret>' . substr($text, $carets[$k]);
        my $block = $blocks[$k] // '';
        my $hint = index($block, $code) == 0 ? substr($block, length $code) : ($block =~ /([^\n]*)\z/)[0];
        $hint =~ s/^\n//;
        $hint =~ s/\s+\z//;
        $hint = '' if $hint eq 'No handlers';
        my @want = length $hint ? split /, /, $hint : ();
        my ($want_active) = grep { $want[$_] =~ /^<.*>\z/ } 0 .. $#want;
        my $got = $lsp->request('textDocument/signatureHelp', { textDocument => { uri => $doc->{uri} },
            position => $doc->position($carets[$k]), context => { triggerKind => 1, isRetrigger => JSON::PP::false } });
        my $sig = $got && $got->{signatures} ? $got->{signatures}[ $got->{activeSignature} // 0 ] : undef;
        if (!@want) {
            $r{extra}++ if $sig;
            next;
        }
        $r{expected}++;
        if (!$sig) {
            push @{ $r{misses} }, 'no answer';
            next;
        }
        my $n = @{ $sig->{parameters} // [] };
        my $active = $sig->{activeParameter} // $got->{activeParameter} // 0;
        if ($n == @want && (!defined $want_active || $active == $want_active)) {
            $r{hit}++;
        } else {
            push @{ $r{misses} }, "$n params active $active, want " . scalar(@want) . ' active ' . ($want_active // '-');
        }
    }
    $lsp->close($doc);
    return \%r;
}

# ---------------------------------------------------------------- report

sub line_for($r) {
    my $s = "$r->{hit}/$r->{expected}";
    $s .= " ext $r->{external_hit}/$r->{external}" if $r->{external};
    $s .= " extra $r->{extra}" if $r->{extra};
    return $s;
}

sub pct($a, $b) { $b ? sprintf('%.0f %%', 100 * $a / $b) : '–' }

sub render($summary, $details) {
    my $out = "# Language server against Camelcade test data\n\n";
    $out .= "Server: " . join(' + ', map {"`$_`"} @{ $opt{server} }) . ". Generated by `scripts/camelcade/lsp-gaps.pl`.\n\n";
    $out .= "Several servers are combined: definition, references and completion answers are\n"
        . "merged, hover and signature help come from the first server that has one, rename edits are\n"
        . "merged from the servers whose prepareRename accepts the position.\n\n" if @{ $opt{server} } > 1;
    $out .= "| Set | Request | Fixtures | Expected | Hit | Rate | Fixtures ≥ 50 % | Library targets answered | Answers where Camelcade has none |\n";
    $out .= "|---|---|---:|---:|---:|---:|---:|---:|---:|\n";
    my %req = (resolve => 'definition', completion => 'completion', hover => 'hover',
        references => 'references', rename => 'rename', signature => 'signatureHelp');
    for my $set (@wanted) {
        my $s = $summary->{$set} or next;
        $out .= sprintf "| %s | `%s` | %d | %d | %d | %s | %s | %s | %d |\n", $set, $req{$set},
            $s->{fixtures}, $s->{expected}, $s->{hit}, pct($s->{hit}, $s->{expected}),
            sprintf("%d/%d", $s->{half} // 0, $s->{scored} // 0),
            ($s->{external} ? "$s->{external_hit}/$s->{external}" : '–'), $s->{extra};
    }
    my %by_title = (resolve => 'reference kind (hits per reference)',
        references => 'reference kind (usages found)',
        completion => 'caret context (fixtures with at least half of the expected items)');
    for my $set (@wanted) {
        my %by;
        for my $r (grep { $_->{set} eq $set && $_->{by} } @$details) {
            for my $k (keys %{ $r->{by} }) {
                $by{$k}[$_] += $r->{by}{$k}[$_] // 0 for 0, 1;
            }
        }
        next unless %by;
        $out .= "\n### $set by $by_title{$set}\n\n| Kind | Hit / expected | Rate |\n|---|---:|---:|\n";
        for my $k (sort { $by{$b}[0] <=> $by{$a}[0] || $a cmp $b } keys %by) {
            $out .= sprintf "| %s | %d/%d | %s |\n", $k, $by{$k}[1], $by{$k}[0], pct($by{$k}[1], $by{$k}[0]);
        }
    }
    for my $set (@wanted) {
        my @rows = grep { $_->{set} eq $set } @$details or next;
        $out .= "\n## $set\n\n| Fixture | Hit / expected | Misses |\n|---|---:|---|\n";
        for my $r (sort { $a->{name} cmp $b->{name} } @rows) {
            my $m = join '; ', @{ $r->{misses} };
            $m =~ s/\|/\\|/g;
            $out .= sprintf "| %s | %s | %s |\n", $r->{name}, line_for($r), $m;
        }
    }
    return $out;
}

sub slurp($path) {
    open my $fh, '<:utf8', $path;
    local $/;
    my $s = <$fh>;
    close $fh;
    $s =~ s/\r\n/\n/g;
    return $s;
}

# ---------------------------------------------------------------- LSP client

package Doc {
    sub new($class, $uri, $text) {
        my @starts = (0);
        push @starts, pos($text) while $text =~ /\n/g;
        return bless { uri => $uri, text => $text, starts => \@starts }, $class;
    }

    sub line_of($self, $offset) {
        my $s = $self->{starts};
        my ($lo, $hi) = (0, $#$s);
        while ($lo < $hi) {
            my $mid = int(($lo + $hi + 1) / 2);
            if ($s->[$mid] <= $offset) { $lo = $mid } else { $hi = $mid - 1 }
        }
        return $lo;
    }

    # The offset of an LSP position (UTF-16 code units in the line).
    sub offset($self, $pos) {
        my $start = $self->{starts}[ $pos->{line} ] // return length $self->{text};
        my ($units, $i) = (0, $start);
        while ($units < $pos->{character} && $i < length $self->{text}) {
            my $c = substr $self->{text}, $i, 1;
            last if $c eq "\n";
            $units += ord($c) > 0xFFFF ? 2 : 1;
            $i++;
        }
        return $i;
    }

    # LSP positions count UTF-16 code units.
    sub position($self, $offset) {
        my $line = $self->line_of($offset);
        my $col  = substr($self->{text}, $self->{starts}[$line], $offset - $self->{starts}[$line]);
        my $units = 0;
        $units += ord($_) > 0xFFFF ? 2 : 1 for split //, $col;
        return { line => $line, character => $units };
    }
}

package Lsp {
    use Time::HiRes qw(time);

    sub new($class, $cmd, $root, $json, $verbose) {
        my ($in, $out, $err);
        $err = Symbol::gensym();
        my $pid = IPC::Open3::open3($in, $out, $err, $cmd);
        binmode $_ for $in, $out;
        $in->autoflush(1);
        my $self = bless { pid => $pid, in => $in, out => $out, err => $err, buf => '', id => 0,
            json => $json, root => $root, verbose => $verbose, diags => {}, version => 0, progress => {} }, $class;
        my $uri = "file://$root";
        my $init = $self->request('initialize', {
            processId => $$, rootUri => $uri,
            workspaceFolders => [ { uri => $uri, name => 'lsp-gaps' } ],
            capabilities => {
                textDocument => {
                    hover => { contentFormat => ['markdown', 'plaintext'] },
                    completion => { completionItem => { snippetSupport => JSON::PP::false } },
                    definition => { linkSupport => JSON::PP::false },
                    rename => { prepareSupport => JSON::PP::true },
                    signatureHelp => { signatureInformation =>
                        { parameterInformation => { labelOffsetSupport => JSON::PP::true } } },
                },
                workspace => { workspaceFolders => JSON::PP::true, workspaceEdit => { documentChanges => JSON::PP::true } },
                window => { workDoneProgress => JSON::PP::true },
                workspace => { workspaceFolders => JSON::PP::true },
            },
        });
        $self->{caps} = $init->{capabilities} // {};
        $self->notify('initialized', {});
        # Without workspace/configuration the server uses its global settings: switch off
        # Perl::Critic, it only slows the first compile and is not measured here.
        $self->notify('workspace/didChangeConfiguration',
            { settings => { perlnavigator => { perlcriticEnabled => JSON::PP::false } } });
        return $self;
    }

    sub open($self, $name, $text) {
        my $path = "$self->{root}/$name";
        CORE::open(my $fh, '>:utf8', $path) or die "$path: $!";
        print $fh $text;
        CORE::close $fh;
        my $doc = Doc->new("file://$path", $text);
        delete $self->{diags}{ $doc->{uri} };
        $self->notify('textDocument/didOpen', { textDocument =>
            { uri => $doc->{uri}, languageId => 'perl', version => ++$self->{version}, text => $text } });
        my $deadline = time + $opt{timeout};
        $self->pump(0.2) until $self->{diags}{ $doc->{uri} } || time > $deadline;
        warn "  no diagnostics for $name within $opt{timeout}s\n" unless $self->{diags}{ $doc->{uri} };
        $self->settle if $opt{settle};
        return $doc;
    }

    # CPU ticks the server used so far; undef without /proc.
    sub cpu_ticks($self) {
        CORE::open(my $fh, '<', "/proc/$self->{pid}/stat") or return;
        my $stat = <$fh>;
        CORE::close $fh;
        my @f = split ' ', substr($stat, rindex($stat, ')') + 2);
        return $f[11] + $f[12];
    }

    sub settle($self) {
        my $deadline = time + $opt{settle};
        my ($last, $quiet_since) = ($self->cpu_ticks, time);
        while (time < $deadline) {
            $self->pump(0.1);
            next if %{ $self->{progress} };
            my $now = $self->cpu_ticks;
            next unless defined $now;
            if ($now != $last) { ($last, $quiet_since) = ($now, time); next; }
            return if time - $quiet_since >= 0.3;
        }
        warn "  server still busy after $opt{settle}s"
            . (%{ $self->{progress} } ? ' (progress open: ' . join(', ', sort keys %{ $self->{progress} }) . ')' : '') . "\n";
    }

    sub close($self, $doc) {
        $self->notify('textDocument/didClose', { textDocument => { uri => $doc->{uri} } });
        (my $path = $doc->{uri}) =~ s{^file://}{};
        unlink $path;
    }

    sub request($self, $method, $params) {
        my $id = ++$self->{id};
        $self->send({ jsonrpc => '2.0', id => $id, method => $method, params => $params });
        my $deadline = time + $opt{timeout};
        while (time < $deadline) {
            if (my $msg = delete $self->{responses}{$id}) {
                warn "  $method: $msg->{error}{message}\n" if $msg->{error} && $self->{verbose};
                return $msg->{result};
            }
            $self->pump(0.5);
        }
        warn "  $method timed out\n";
        return;
    }

    sub notify($self, $method, $params) {
        $self->send({ jsonrpc => '2.0', method => $method, params => $params });
    }

    sub send($self, $msg) {
        delete $msg->{params} if exists $msg->{params} && !defined $msg->{params};
        my $body = $self->{json}->encode($msg);
        print { $self->{in} } 'Content-Length: ' . length($body) . "\r\n\r\n" . $body;
    }

    sub pump($self, $wait) {
        my $sel = IO::Select->new($self->{out}, $self->{err});
        for my $fh ($sel->can_read($wait)) {
            my $n = sysread $fh, my $chunk, 65536;
            die "language server exited\n" if !$n && $fh == $self->{out};
            if ($fh == $self->{err}) {
                print STDERR $chunk if $self->{verbose} && $n;
                next;
            }
            $self->{buf} .= $chunk;
        }
        while ($self->{buf} =~ /\AContent-Length: (\d+)\r\n(?:[^\r\n]+\r\n)*\r\n/) {
            my ($len, $head) = ($1, length $&);
            last if length($self->{buf}) < $head + $len;
            my $body = substr $self->{buf}, $head, $len;
            substr($self->{buf}, 0, $head + $len) = '';
            my $msg = eval { $self->{json}->decode($body) }
                or die "bad message from server ($@): " . substr($body, 0, 300) . "\n";
            $self->dispatch($msg);
        }
    }

    sub dispatch($self, $msg) {
        if (defined $msg->{id} && !defined $msg->{method}) {
            $self->{responses}{ $msg->{id} } = $msg;
        } elsif (defined $msg->{id}) {
            # Server → client requests (progress tokens, registrations, configuration): accept.
            my $result = $msg->{method} eq 'workspace/configuration'
                ? [ map { undef } @{ $msg->{params}{items} // [] } ]
                : undef;
            $self->send({ jsonrpc => '2.0', id => $msg->{id}, result => $result });
        } elsif ($msg->{method} eq '$/progress') {
            my ($token, $kind) = ($msg->{params}{token}, $msg->{params}{value}{kind} // '');
            if ($kind eq 'begin') { $self->{progress}{$token} = 1 }
            elsif ($kind eq 'end') { delete $self->{progress}{$token} }
        } elsif ($msg->{method} eq 'textDocument/publishDiagnostics') {
            $self->{diags}{ $msg->{params}{uri} } = $msg->{params}{diagnostics};
        } elsif ($msg->{method} eq 'window/logMessage' && $self->{verbose}) {
            print STDERR "  log: $msg->{params}{message}\n";
        }
    }

    sub shutdown($self) {
        $self->request('shutdown', undef);
        $self->notify('exit', undef);
        CORE::close $self->{in};
        my $deadline = time + 2;
        while (time < $deadline) {
            return if waitpid($self->{pid}, POSIX::WNOHANG()) != 0;
            select undef, undef, undef, 0.1;
        }
        kill 'TERM', $self->{pid};
        waitpid $self->{pid}, 0;
    }
}

# Several servers for one language, combined as an editor that runs them side by side does:
# locations and completion items of all servers are merged, hover and signature help are
# answered by the first server in order that has something, rename by the servers that accept
# the position in prepareRename.
package Multi {
    sub new($class, @servers) { bless { servers => \@servers }, $class }

    sub open($self, $name, $text) {
        my $doc;
        $doc = $_->open($name, $text) for @{ $self->{servers} };
        return $doc;
    }

    sub close($self, $doc) {
        $_->notify('textDocument/didClose', { textDocument => { uri => $doc->{uri} } }) for @{ $self->{servers} };
        (my $path = $doc->{uri}) =~ s{^file://}{};
        unlink $path;
    }

    sub request($self, $method, $params) {
        return $self->rename($params) if $method eq 'textDocument/rename';
        my @answers = map { $_->request($method, $params) } @{ $self->{servers} };
        if ($method eq 'textDocument/hover' || $method eq 'textDocument/signatureHelp') {
            return (grep { defined } @answers)[0];
        }
        if ($method eq 'textDocument/completion') {
            return [ map { !defined $_ ? () : ref $_ eq 'ARRAY' ? @$_ : @{ $_->{items} // [] } } @answers ];
        }
        my (@out, %seen);
        for my $a (grep { defined } @answers) {
            for my $l (ref $a eq 'ARRAY' ? @$a : $a) {
                my $uri   = $l->{uri} // $l->{targetUri};
                my $start = ($l->{range} // $l->{targetSelectionRange})->{start};
                push @out, $l unless $seen{"$uri:$start->{line}:$start->{character}"}++;
            }
        }
        return \@out;
    }

    # The servers that announce rename; with several, those whose prepareRename accepts the
    # position, else the first. Their edits are merged.
    sub rename($self, $params) {
        my @able = grep { $_->{caps}{renameProvider} } @{ $self->{servers} };
        if (@able > 1) {
            my %at = (textDocument => $params->{textDocument}, position => $params->{position});
            my @ok = grep { defined $_->request('textDocument/prepareRename', \%at) } @able;
            @able = @ok ? @ok : ($able[0]);
        }
        my $merged;
        for my $edit (grep { defined } map { $_->request('textDocument/rename', $params) } @able) {
            $merged //= { changes => {} };
            for my $change (main::edit_changes($edit)) {
                push @{ $merged->{changes}{ $change->[0] } }, @{ $change->[1] };
            }
        }
        return $merged;
    }

    sub shutdown($self) { $_->shutdown for @{ $self->{servers} } }
}
