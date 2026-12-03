#!/usr/bin/env bash
# Runs every case of the shape stress corpus through `--check` and
# `--heatmap`, each in a root of its own, under a wall and a memory bound.
# A case fails when a run is killed by either bound or exits nonzero.
#
#   stress/shapes/run.sh [<perl-lsp binary>] [<seconds>] [<address-space bytes>]
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../../target/release/perl-lsp}
wall=${2:-60}
mem=${3:-4000000000}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME=$work/cache

mkdir -p "$work/gen"
perl "$here/gen.pl" "$work/gen" || exit 2

fail=0
run_case() {
    local name=$1; shift
    local root=$work/roots/$name
    mkdir -p "$root/lib"
    cp "$@" "$root/lib/"
    for verb in --check --heatmap; do
        local start=$(date +%s.%N)
        PERL_LSP_GHOST_STATS=1 timeout "$wall" prlimit --as="$mem" "$bin" $verb "$root" >"$work/out" 2>"$work/err"
        local rc=$?
        local secs=$(echo "$(date +%s.%N) - $start" | bc)
        local leaks=$(grep -c 'lattice.pass_name_outlived_pass' "$work/err")
        local capped=$(grep -c 'query_rec.depth_cap' "$work/err")
        # --check exits 1 when it has diagnostics to report.
        local ok=ok
        if [ "$rc" -ge 2 ] || [ "$leaks" != 0 ]; then ok=FAIL; fail=1; fi
        printf '%-12s %-9s %6.2fs rc=%s leaks=%s depth-cap=%s %s\n' "$name" "$verb" "$secs" "$rc" "$leaks" "$capped" "$ok"
    done
}

for f in "$here"/lib/*.pm "$work"/gen/*.pm; do
    name=$(basename "$f" .pm)
    case $name in
        CrossA) run_case Cross "$here/lib/CrossA.pm" "$here/lib/CrossB.pm" ;;
        CrossB) ;;
        *) run_case "$name" "$f" ;;
    esac
done
exit $fail
