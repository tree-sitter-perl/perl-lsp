#!/usr/bin/env bash
# Runs the shape stress corpus through `--check` and `--heatmap`, each case
# in a root of its own, under a wall and a memory bound, and stops at the
# first case that fails: a run killed by either bound, a run that exits with
# an error, a family that grows faster than its source, or a case over its
# ceiling.
#
#   stress/shapes/run.sh [<perl-lsp binary>] [<seconds>] [<address-space bytes>]
#
# Growth is the fact this suite is for (`growth.tsv`): each family of
# `curves/` (`<family>-<n>.pm`) and of the generated cases (`<Family><n>`)
# runs at its smallest and largest size, and its work may grow at most 1.5
# times as fast as its source in bytes (a curve's both over the floor's). Work is the
# sum of the ghost counters under a prefix, one per row: a family may have
# several rows for one verb, and each is held to the rule. `ceilings.tsv` caps the few cases whose amount itself is the fact.
# A row for `--equiv-dump` in either table is what makes a case run that
# verb. A case's extension says its language: `.pm` runs as Perl, `.py`,
# `.php` and `.cpp` under `--lang`, and the binary must be built with that
# language in. `xfail.tsv` names what is known to fail today: dying or
# growing too fast is XFAIL, passing is XPASS and fails the suite until the
# row is dropped.
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../../target/release/perl-lsp}
wall=${2:-10}
mem=${3:-2000000000}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME=$work/cache
# `deps/` is a dependency every case can load and none indexes: a case that
# crosses into a dependency's stored rows `use`s a module from it.
export PERL5LIB=$here/deps${PERL5LIB:+:$PERL5LIB}

mkdir -p "$work/gen"
perl "$here/gen.pl" "$work/gen" || exit 2

# Whether xfail.tsv says FAMILY grows too fast under VERB and COUNTER.
grows_known() { awk -v f="$1" -v v="$2" -v c="$3" '!/^#/ && $1 == f && $2 == v && $3 == "growth" && $4 == c { print "growth"; exit }' "$here/xfail.tsv"; }

# Column n (default 3) of the row for a key and verb, or nothing.
row() { awk -v c="$2" -v v="$3" -v n="${4:-3}" '!/^#/ && $1 == c && $2 == v { print $n; exit }' "$1"; }

# Sum of the counters under a prefix in a ghost file; nothing when the run
# left no file.
work_in() {
    [ -s "$1" ] || return 0
    perl -MJSON::PP -e '
        my ($file, $prefix) = @ARGV; open my $fh, "<", $file or die; local $/;
        my $c = decode_json(<$fh>)->{counters}; my $h = 0;
        $h += $c->{$_} for grep { index($_, $prefix) == 0 } keys %$c;
        print "$h\n"' "$1" "$2"
}

suite_start=$(date +%s.%N)
stop() {
    printf 'suite wall %.0fs: stopped at the first failure\n' "$(echo "$(date +%s.%N) - $suite_start" | bc)"
    exit 1
}

# Size of a case: its bytes, over the floor's for a curve (which carries the
# floor's `strict` and `warnings`); a generated case carries neither.
size_of() {
    local n
    if [ -d "$1" ]; then n=$(find "$1" -type f -exec cat {} + | wc -c); else n=$(wc -c <"$1"); fi
    case $1 in "$here"/curves/*) n=$((n - $(wc -c <"$here/curves/floor.pm"))) ;; esac
    echo "$n"
}

# Counters a case is read under for a verb: every growth row of its family,
# its ceiling's, or `hop.` when it has neither.
counters_of() {
    local name=$1 family=$2 verb=$3
    local -a cs
    mapfile -t cs < <(awk -v f="$family" -v v="$verb" '!/^#/ && $1 == f && $2 == v { print $3 }' "$here/growth.tsv")
    local c=$(row "$here/ceilings.tsv" "$name" "$verb" 4)
    [ -n "$c" ] && cs+=("$c")
    [ "${#cs[@]}" -gt 0 ] || cs=(hop.)
    printf '%s\n' "${cs[@]}" | awk '!seen[$0]++'
}

# run_case NAME FAMILY FILE|DIRECTORY... : every verb the case is gated on, failing
# fast. Sets WORK[NAME/VERB/COUNTER] to its work under each counter it is
# read under for that verb, over the floor's for a curve.
declare -A WORK LIMIT STOPPED
run_case() {
    local name=$1 family=$2; shift 2
    [ -d "$1" ] && set -- "$1"/*
    local -a lang=()
    case $1 in
        *.py) lang=(--lang python) ;;
        *.php) lang=(--lang php) ;;
        *.cpp) lang=(--lang cpp) ;;
    esac
    local root=$work/roots/$name
    mkdir -p "$root/lib"
    cp -r "$@" "$root/lib/"
    for verb in --check --heatmap --equiv-dump; do
        local max=$(row "$here/ceilings.tsv" "$name" "$verb")
        local ceiling=$(row "$here/ceilings.tsv" "$name" "$verb" 4)
        local grows=$(row "$here/growth.tsv" "$family" "$verb" 2)
        local -a counters
        mapfile -t counters < <(counters_of "$name" "$family" "$verb")
        local known=$(row "$here/xfail.tsv" "$name" "$verb")
        local -a cmd=("$bin" "${lang[@]}" "$verb" "$root")
        # The off-by-default checks too: an input only they read does no work
        # otherwise, and a row that sees no work fails.
        [[ $family/$verb = Checks*/--check ]] && cmd+=(--use-after-move --optional-deref --deref-shape --argument-may-break-sub --redundant-guard --unresolved-dispatch --override-breaks-parent --misspelled-class)
        if [ "$verb" = --equiv-dump ]; then
            [ -n "$max$known$grows" ] || [ "$name" = floor ] || continue
            mkdir -p "$work/dump"
            cmd=("$bin" "${lang[@]}" "$verb" "$work/dump" "$root/lib/$(basename "$1")")
        fi
        rm -f "$work/ghost.json"
        local start=$(date +%s.%N)
        # --kill-after: a run that ignores the wall's SIGTERM still ends.
        PERL_LSP_GHOST_STATS=1 PERL_LSP_GHOST_JSON=$work/ghost.json \
            PERL_LSP_GHOST_LIMIT=${LIMIT[$name/$verb]:-} \
            timeout --kill-after=5 "${known:-$wall}" prlimit --as="$mem" "${cmd[@]}" >"$work/out" 2>"$work/err"
        local rc=$?
        local secs=$(echo "$(date +%s.%N) - $start" | bc)
        local leaks=$(grep -c 'lattice.pass_name_outlived_pass' "$work/err")
        if [ "$name" = floor ]; then cp "$work/ghost.json" "$work/floor$verb.json" 2>/dev/null; fi
        local net=- shown= counter
        for counter in "${counters[@]}"; do
            local hops=$(work_in "$work/ghost.json" "$counter") base=0 n=-
            case $1 in "$here"/curves/*) [ "$name" = floor ] || base=$(work_in "$work/floor$verb.json" "$counter") ;; esac
            [ -n "$hops" ] && n=$((hops - ${base:-0}))
            WORK[$name/$verb/$counter]=$n
            [ "$counter" = "${ceiling:-hop.}" ] && net=$n
            shown+="${shown:+,}$counter=$n"
        done
        # --check exits 1 when it has diagnostics to report.
        local ok=ok
        # 3: the binary stopped itself at the limit of the counter it names.
        if [ "$rc" = 3 ] && [ -n "${LIMIT[$name/$verb]:-}" ]; then
            local tripped=$(sed -n 's/^ghost limit: the counters under `\(.*\)` passed.*/\1/p' "$work/err" | head -1)
            if [ "$(grows_known "$family" "$verb" "$tripped")" = growth ]; then ok=XFAIL; else ok=GROWS; fi
            shown+=" stopped-by=$tripped"
        elif [ -n "$known" ]; then
            if [ "$rc" -ge 2 ]; then ok=XFAIL; else ok=XPASS; fi
        elif [ "$rc" -ge 2 ] || [ "$leaks" != 0 ]; then ok=FAIL
        elif [ -n "$max" ] && { [ "$net" = - ] || [ "$net" -gt "$max" ]; }; then ok=OVER
        fi
        printf '%-18s %-12s %6.2fs rc=%s leaks=%s work=%s max=%s limit=%s %s\n' \
            "$name" "$verb" "$secs" "$rc" "$leaks" "$shown" "${max:--}" "${LIMIT[$name/$verb]:--}" "$ok"
        case $ok in ok|XFAIL) ;; *) sed 's/^/    /' "$work/err" | tail -5; stop ;; esac
        # A known blowup stopped at its limit or the wall has shown what it
        # is: its other verbs would only blow up again, slowly.
        [ "$ok" = XFAIL ] && { [ "$rc" = 3 ] || [ "$rc" = 124 ]; } && { STOPPED[$name]=1; STOPPED[$name/$verb]=1; break; }
    done
}

# check_growth FAMILY SMALL_NAME SMALL_FILE BIG_NAME BIG_FILE
check_growth() {
    local family=$1 sn=$2 sf=$3 bn=$4 bf=$5
    local sl=$(size_of "$sf") bl=$(size_of "$bf")
    while read -r verb counter; do
        local ws=${WORK[$sn/$verb/$counter]:--} wb=${WORK[$bn/$verb/$counter]:--}
        # A run stopped at a limit read every counter part way, and the
        # verbs after it did not run.
        [ -n "${STOPPED[$bn/$verb]:-}" ] && continue
        [ "$wb" = - ] && [ -n "${STOPPED[$bn]:-}" ] && continue
        local known=$(grows_known "$family" "$verb" "$counter")
        local ok
        if [ "$ws" = - ] || [ "$wb" = - ] || [ "$wb" -le 0 ]; then ok=FAIL
        # wb/max(ws,1) <= 1.5 * bl/sl, in integers.
        elif [ $((2 * wb * sl)) -le $((3 * bl * (ws > 1 ? ws : 1))) ]; then ok=ok
        else ok=GROWS
        fi
        if [ "$known" = growth ]; then
            if [ "$ok" = GROWS ]; then ok=XFAIL; else ok=XPASS; fi
        fi
        printf '%-18s %-12s growth: %s bytes %s %s, %s bytes %s %s %s\n' "$family" "$verb" "$sl" "$ws" "$counter" "$bl" "$wb" "$counter" "$ok"
        case $ok in ok|XFAIL) ;; *) stop ;; esac
    done < <(awk -v f="$family" '!/^#/ && $1 == f { print $2, $3 }' "$here/growth.tsv")
}

# Members of each family, by size: "family size name file".
members() {
    for f in "$here"/curves/*.pm "$work"/gen/*; do
        local name=$(basename "$f"); name=${name%.*}
        if [[ $name =~ ^(.*[a-z])-([0-9]+)$ ]] || [[ $name =~ ^([A-Z][A-Za-z]*[a-z])([0-9]+)$ ]]; then
            echo "${BASH_REMATCH[1]} ${BASH_REMATCH[2]} $name $f"
        fi
    done | sort -k1,1 -k2,2n
}

# The floor first: every case's work is read against it.
run_case floor floor "$here/curves/floor.pm"
declare -A RAN
for family in $(awk '!/^#/ { print $1 }' "$here/growth.tsv" | sort -u); do
    mapfile -t of < <(members | awk -v f="$family" '$1 == f')
    [ "${#of[@]}" -ge 2 ] || { echo "$family: growth.tsv names a family with fewer than two sizes"; stop; }
    read -r _ _ sn sf <<<"${of[0]}"
    read -r _ _ bn bf <<<"${of[-1]}"
    run_case "$sn" "$family" "$sf"
    # The large size may do what its growth allows over the small one's work:
    # the binary stops itself the moment its counters pass that.
    while read -r verb counter; do
        ws=${WORK[$sn/$verb/$counter]:--}
        [ "$ws" = - ] && continue
        base=0
        case $bf in "$here"/curves/*) base=$(work_in "$work/floor$verb.json" "$counter") ;; esac
        cap="$counter=$((3 * (ws > 1 ? ws : 1) * $(size_of "$bf") / (2 * $(size_of "$sf")) + ${base:-0}))"
        LIMIT[$bn/$verb]="${LIMIT[$bn/$verb]:+${LIMIT[$bn/$verb]},}$cap"
    done < <(awk -v f="$family" '!/^#/ && $1 == f { print $2, $3 }' "$here/growth.tsv")
    run_case "$bn" "$family" "$bf"
    RAN[$sn]=1; RAN[$bn]=1
    check_growth "$family" "$sn" "$sf" "$bn" "$bf"
done
# Every other case: crashes, the wall and its ceiling.
for f in "$here"/lib/*.* "$here"/curves/*.pm "$work"/gen/*; do
    name=$(basename "$f"); name=${name%.*}
    [ -n "${RAN[$name]:-}" ] && continue
    case $name in
        floor | CrossB | GrowUser) ;;
        CrossA) run_case Cross Cross "$here/lib/CrossA.pm" "$here/lib/CrossB.pm" ;;
        Grow) run_case Grow Grow "$here/lib/Grow.pm" "$here/lib/GrowUser.pm" ;;
        *) run_case "$name" "$name" "$f" ;;
    esac
done
printf 'suite wall %.0fs\n' "$(echo "$(date +%s.%N) - $suite_start" | bc)"
