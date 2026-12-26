#!/usr/bin/env bash
# Order-freedom sweep: every file of a fixed list, dumped two ways by one
# binary, must give the same analysis and the same answers.
#
#   scripts/equiv/sweep.sh BINARY LIST OUT
#
# Per file, each run in a fresh cache:
#   fwd    --equiv-dump, the answers asked in their written order
#   rev    the same, asked last first (PERL_LSP_EQUIV_ASK_ORDER=reverse)
# A file fails when a run exits nonzero (a crash, a debug assertion, the
# per-run time cap) or when the rev dump differs from fwd. A listed
# file that does not exist fails too, so the set never shrinks unseen.
#
# known-order-dependent.txt names the files whose answers still turn on the
# order. One of those that differs is reported and does not fail; one that no
# longer differs fails until its row is dropped, and so does a row that LIST
# does not sweep. A crash or a timeout fails for them as for any other file.
#
# Env: SWEEP_JOBS (default: nproc), SWEEP_SECONDS (per-run cap, default 180).
# Exit 0 only if no file fails. OUT/failures.tsv names each failure and
# OUT/known.tsv each known file that differed; the dumps of both are kept
# under OUT/files/<n>/, a passing file's are deleted.
set -uo pipefail

bin=$(realpath "$1"); list=$(realpath "$2"); out=$3
jobs=${SWEEP_JOBS:-$(nproc)}
cap=${SWEEP_SECONDS:-180}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out/files"
out=$(realpath "$out")
: > "$out/failures.tsv"
: > "$out/known.tsv"
known=$here/known-order-dependent.txt
: > "$out/times.tsv"

one() {
    local i=$1 f=$2 d=$out/files/$1 why=""
    if [ ! -f "$f" ]; then
        printf '%s\tmissing\t%s\n' "$i" "$f" >> "$out/failures.tsv"
        return
    fi
    mkdir -p "$d"
    local start end mode rc
    start=$(date +%s)
    for mode in fwd rev; do
        local env=()
        case $mode in
            rev) env=(PERL_LSP_EQUIV_ASK_ORDER=reverse) ;;
        esac
        env "${env[@]}" XDG_CACHE_HOME="$d/cache-$mode" \
            timeout "$cap" "$bin" --equiv-dump "$d/$mode" "$f" > /dev/null 2> "$d/$mode.err"
        rc=$?
        rm -rf "$d/cache-$mode"
        if [ $rc -eq 124 ]; then
            why+="$mode:timeout "
        elif [ $rc -ne 0 ]; then
            why+="$mode:exit-$rc "
        fi
    done
    for mode in rev; do
        [ -d "$d/$mode" ] && [ -d "$d/fwd" ] || continue
        # A dump's name carries its content's hash: equal name sets, equal dumps.
        if ! diff -q <(find "$d/fwd" -name '*.json' -printf '%f\n' | sort) \
                     <(find "$d/$mode" -name '*.json' -printf '%f\n' | sort) > /dev/null; then
            why+="$mode:differs "
        fi
    done
    end=$(date +%s)
    printf '%s\t%s\t%s\n' "$i" "$((end - start))" "$f" >> "$out/times.tsv"
    if grep -qxF -- "$f" "$known"; then
        case $why in
            "rev:differs ")
                printf '%s\t%s\n' "$i" "$f" >> "$out/known.tsv"
                return ;;
            "") why="no-longer-differs:drop-its-row-in-known-order-dependent.txt " ;;
        esac
    fi
    if [ -n "$why" ]; then
        printf '%s\t%s\t%s\n' "$i" "${why% }" "$f" >> "$out/failures.tsv"
    else
        rm -rf "$d"
    fi
}
export -f one
export out bin cap known

grep -v '^\s*\(#\|$\)' "$list" | nl -ba -w1 -s$'\t' \
    | xargs -P "$jobs" -n1 -d '\n' bash -c 'one "${0%%$'"'"'\t'"'"'*}" "${0#*$'"'"'\t'"'"'}"'

grep -v '^\s*\(#\|$\)' "$known" | grep -vxFf "$list" \
    | sed 's/^/0\tknown-but-not-swept\t/' >> "$out/failures.tsv"

total=$(grep -vc '^\s*\(#\|$\)' "$list")
failed=$(wc -l < "$out/failures.tsv")
echo "sweep: $total files, $failed failed, $(wc -l < "$out/known.tsv") known to differ (rev = reverse ask order)"
sort -n "$out/known.tsv" | sed 's/^/known\t/'
if [ "$failed" -gt 0 ]; then
    sort -n "$out/failures.tsv" | head -50
    # The first few differences, explained by the equivalence differ.
    sort -n "$out/failures.tsv" | grep differs | head -5 | while IFS=$'\t' read -r i why f; do
        for mode in rev; do
            case $why in *"$mode:differs"*)
                echo "--- $f: fwd vs $mode"
                python3 "$here/diff.py" "$out/files/$i/fwd" "$out/files/$i/$mode" 2>&1 | head -40 ;;
            esac
        done
    done
    exit 1
fi
