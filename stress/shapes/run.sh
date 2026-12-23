#!/usr/bin/env bash
# Runs every case of the shape stress corpus through `--check` and
# `--heatmap`, each in a root of its own, under a wall and a memory bound.
# A case fails when a run is killed by either bound, exits with an error, or
# does more work than its ceiling allows.
#
#   stress/shapes/run.sh [<perl-lsp binary>] [<seconds>] [<address-space bytes>]
#
# Work is the sum of the ghost counters named by a prefix: `hop.` unless the
# case's row in `ceilings.tsv` names another in a fourth column (a cost the
# hops do not see, such as the size of the systems the solver solves). For a
# case under `curves/` it is read less the same sum for `curves/floor.pm`
# under the same verb, so it counts the shape and not the `strict`/`warnings`
# the installed perl ships. `ceilings.tsv` bounds it per case and verb (the
# #-lines there say how a ceiling is set); a case with no row there is not
# gated on work. A row for
# `--equiv-dump` in either table is what makes a case run that verb.
# A case's extension says its language: `.pm` runs as Perl, `.py`, `.php` and `.cpp`
# under `--lang`, and the binary must be built with that language in.
# `xfail.tsv` names the runs known to die at a bound, each with a wall of
# its own: dying is XFAIL, finishing is XPASS and fails the suite until the
# row is dropped.
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../../target/release/perl-lsp}
wall=${2:-60}
mem=${3:-2000000000}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME=$work/cache
# `deps/` is a dependency every case can load and none indexes: a case that
# crosses into a dependency's stored rows `use`s a module from it.
export PERL5LIB=$here/deps${PERL5LIB:+:$PERL5LIB}

mkdir -p "$work/gen"
perl "$here/gen.pl" "$work/gen" || exit 2

# Third column of the row for a case and verb, or nothing.
row() { awk -v c="$2" -v v="$3" -v n="${4:-3}" '!/^#/ && $1 == c && $2 == v { print $n; exit }' "$1"; }

# Sum of the counters under a prefix in a ghost file, then frame/join
# recurrence passes; nothing when the run left no file.
work_in() {
    [ -s "$1" ] || return 0
    perl -MJSON::PP -e '
        my ($file, $prefix) = @ARGV; open my $fh, "<", $file or die; local $/;
        my $c = decode_json(<$fh>)->{counters}; my $h = 0;
        $h += $c->{$_} for grep { index($_, $prefix) == 0 } keys %$c;
        printf "%d %s/%s\n", $h, map { $c->{"$_.recurrence_passes"} // "-" } qw(frame join)' "$1" "$2"
}

fail=0
suite_start=$(date +%s.%N)
run_case() {
    local name=$1; shift
    local -a lang=()
    case $1 in
        *.py) lang=(--lang python) ;;
        *.php) lang=(--lang php) ;;
        *.cpp) lang=(--lang cpp) ;;
    esac
    local root=$work/roots/$name
    mkdir -p "$root/lib"
    cp "$@" "$root/lib/"
    for verb in --check --heatmap --equiv-dump; do
        local max=$(row "$here/ceilings.tsv" "$name" "$verb")
        local counter=$(row "$here/ceilings.tsv" "$name" "$verb" 4)
        counter=${counter:-hop.}
        local known=$(row "$here/xfail.tsv" "$name" "$verb")
        local -a cmd=("$bin" "${lang[@]}" "$verb" "$root")
        if [ "$verb" = --equiv-dump ]; then
            [ -n "$max$known" ] || [ "$name" = floor ] || continue
            mkdir -p "$work/dump"
            cmd=("$bin" "${lang[@]}" "$verb" "$work/dump" "$root/lib/$(basename "$1")")
        fi
        rm -f "$work/ghost.json"
        local start=$(date +%s.%N)
        # --kill-after: a run that ignores the wall's SIGTERM still ends.
        PERL_LSP_GHOST_STATS=1 PERL_LSP_GHOST_JSON=$work/ghost.json \
            timeout --kill-after=5 "${known:-$wall}" prlimit --as="$mem" "${cmd[@]}" >"$work/out" 2>"$work/err"
        local rc=$?
        local secs=$(echo "$(date +%s.%N) - $start" | bc)
        local leaks=$(grep -c 'lattice.pass_name_outlived_pass' "$work/err")
        # Chases the work budget cut short.
        local cuts=$(work_in "$work/ghost.json" budget.cut. | cut -d' ' -f1)
        # Work under the counter, then frame/join recurrence passes; empty when the run died.
        local hops= passes=- base=
        read -r hops passes < <(work_in "$work/ghost.json" "$counter")
        local net=${hops:--}
        if [ "$name" = floor ]; then cp "$work/ghost.json" "$work/floor$verb.json" 2>/dev/null
        elif [ -n "$over_floor" ]; then
            read -r base _ < <(work_in "$work/floor$verb.json" "$counter")
            if [ -n "$hops" ] && [ -n "$base" ]; then net=$((hops - base)); else net=-; fi
        fi
        # --check exits 1 when it has diagnostics to report.
        local ok=ok
        if [ -n "$known" ]; then
            if [ "$rc" -ge 2 ]; then ok=XFAIL; else ok=XPASS; fail=1; fi
        elif [ "$rc" -ge 2 ] || [ "$leaks" != 0 ]; then ok=FAIL; fail=1
        elif [ -n "$max" ] && { [ "$net" = - ] || [ "$net" -gt "$max" ]; }; then ok=OVER; fail=1
        fi
        printf '%-12s %-12s %6.2fs rc=%s leaks=%s cuts=%s work=%s max=%s passes=%s %s\n' \
            "$name" "$verb" "$secs" "$rc" "$leaks" "${cuts:--}" "$net" "${max:--}" "$passes" "$ok"
    done
}

# The floor first: every curve's work is read against it.
over_floor=
run_case floor "$here/curves/floor.pm"
for f in "$here"/lib/*.* "$here"/curves/*.pm "$work"/gen/*.*; do
    name=$(basename "$f" .pm)
    over_floor=; [ "$(dirname "$f")" = "$here/curves" ] && over_floor=1
    case $name in
        floor) ;;
        CrossA) run_case Cross "$here/lib/CrossA.pm" "$here/lib/CrossB.pm" ;;
        CrossB) ;;
        *) run_case "$name" "$f" ;;
    esac
done
printf 'suite wall %.0fs\n' "$(echo "$(date +%s.%N) - $suite_start" | bc)"
exit $fail
