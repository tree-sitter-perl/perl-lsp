#!/usr/bin/env bash
# Paren census: does the build read a value the same when it is parenthesized?
#
#   scripts/paren-census/run.sh <file-list> [<work-dir>] [<perl-lsp>]
#
# For each slot (call argument, assignment right side, return value, ternary
# arm) wrap.py writes every listed file twice, as written and with each such
# value wrapped in `( )`, keeping files the wrap leaves free of parse errors.
# Both copies are dumped (`--equiv-dump`) and cmp.py compares the analyses
# with spans removed. A file that differs is a reader that saw the paren.
set -uo pipefail
list=${1:?usage: run.sh <file-list> [<work-dir>] [<perl-lsp>]}
work=${2:-${TMPDIR:-/tmp}/paren-census}
bin=${3:-$(git rev-parse --show-toplevel)/target/release/perl-lsp}
here=$(cd "$(dirname "$0")" && pwd)
export XDG_CACHE_HOME=$work/cache
for slot in args rhs ret tern; do
    d=$work/$slot
    [ -d "$d/orig" ] || python3 "$here/wrap.py" "$bin" "$list" "$d" "$slot" >/dev/null
    for side in orig wrap; do
        rm -rf "$d/dump-$side"; mkdir -p "$d/dump-$side"
        ls "$d/$side"/*.pm | xargs "$bin" --equiv-dump "$d/dump-$side" >/dev/null 2>&1
    done
    echo "== $slot: $(python3 "$here/cmp.py" "$d" "${EXAMPLES:-0}")"
done
