#!/usr/bin/env bash
# Lists the tests a branch adds or changes, and the lines it adds that spell
# a banned shape. A hit is a place to read, not a verdict, and no hits is not
# a pass: a sweep usually hides in a helper the test calls.
#
#   .claude/skills/test-review/probe.sh <base>    the PR's own base branch
set -euo pipefail

base=${1:?usage: probe.sh <base ref, the branch this PR merges into>}
cd "$(git rev-parse --show-toplevel)"
from=$(git merge-base "$base" HEAD)

# A diff leaves out files git does not know yet, so a new one would go unread.
untracked=$(git ls-files --others --exclude-standard -- '*.rs')
if [ -n "$untracked" ]; then
  printf 'git add these first, the probe cannot see them:\n%s\n' "$untracked" >&2
  exit 1
fi

# Every added line, committed or not, as `file:line:text`.
added() {
  git diff --no-ext-diff --no-color -U0 "$from" -- "$@" | awk '
    /^\+\+\+ /  { file = substr($0, 7); next }
    /^@@ /      { split($3, at, ","); line = substr(at[1], 2) + 0; next }
    /^\+/       { print file ":" line ":" substr($0, 2); line++ }'
}

rust=$(added '*.rs')
tests=$(git diff --no-ext-diff --no-color --function-context "$from" -- '*.rs' | awk '
  /^\+\+\+ /                                  { file = substr($0, 7); name = ""; next }
  /^@@ /                                      { name = ""; is_test = 0; next }
  /^[ +]?[ \t]*#\[(tokio::)?test/             { is_test = 1; next }
  /^[ +]?[ \t]*(pub )?(async )?fn [a-z0-9_]+/ {
    name = $0; sub(/.*fn /, "", name); sub(/[^a-z0-9_].*/, "", name)
    if (!is_test) name = ""
    is_test = 0
    if (name != "" && /^\+/) print file ": " name
    next
  }
  /^[+-]/ && name != ""                       { print file ": " name }' | sort -u)

echo "== tests added or changed since $(git rev-parse --short "$from")"
echo "${tests:-none}"

hits() {
  local found
  found=$(grep -E "$2" <<<"$rust" || true)
  printf '\n== %s\n%s\n' "$1" "${found:-none}"
}
hits "random values, seeded or not" '\bRng\b|\brng\b|\bLcg\b|\bseeds?\b|\brand(om)?(::|_|\()|proptest|quickcheck|wrapping_mul\(0x'
hits "a sweep over files, a grid or orders" 'read_dir|WalkDir|walk_files|corpus|permutations|\.rev\(\) *\{|for (seed|round|step|order|arity|demand|perm)\b|any_(ask_)?order'
hits "our code compared with itself" 'without_[a-z_]*memo|equivalence_dump|\b(fresh|control|oracle|baseline|cold|warm|forward|reverse|shared|lone|serial|parallel|cached|uncached)\b.*assert|assert(_eq)?!.*\b(fresh|control|oracle|baseline|cold|warm|forward|reverse|shared|lone|serial|parallel|cached|uncached)'
hits "waiting for something to settle" 'sleep\(|wait_(idle|resolved|for|until)|recv_timeout|Duration::from_|deadline|\bpoll'
hits "elapsed time" 'Instant::now|\.elapsed\(|SystemTime::now'
hits "a test hidden instead of fixed" '#\[ignore|fn fuzz_'

config=$(added .config .github/workflows)
printf '\n== test budgets and CI jobs\n%s\n' "${config:-none}"
