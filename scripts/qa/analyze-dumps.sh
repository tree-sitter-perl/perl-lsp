#!/usr/bin/env bash
# Usage: ./scripts/qa/analyze-dumps.sh [DUMPS_DIR]
# Categorizes type-inference findings across a directory of
# `--dump-package` JSON outputs:
#   - per-package return-type coverage table
#   - non-framework classes where $self typed as the rep (HashRef/ArrayRef)
#   - return_type_provenance distribution (PluginOverride / ReducerFold / Delegation / null)
set -euo pipefail

DUMPS="${1:-qa-workspace/dumps}"
[ -d "$DUMPS" ] || { echo "missing dumps dir: $DUMPS"; exit 1; }

shopt -s nullglob
files=("$DUMPS"/*.json)
[ ${#files[@]} -gt 0 ] || { echo "no .json files in $DUMPS"; exit 1; }

echo "=== per-package coverage ==="
for f in "${files[@]}"; do
  jq -r '
    {
      pkg: .package,
      total: (.subs | length),
      bag: ([.subs[] | select(.bag_return_type != null)] | length)
    } | "\(.pkg)\t\(.total)\t\(.bag)"
  ' "$f"
done | sort | awk -F'\t' '
  BEGIN { printf "%-45s %-6s %-6s\n", "package", "subs", "typed" }
  { printf "%-45s %-6s %-6s\n", $1, $2, $3 }
'

echo
echo "=== bless-rep precedence: \$self typed as rep in non-framework classes ==="
for f in "${files[@]}"; do
  jq -r '
    .package as $p | .framework as $fw
    | if $fw == null then
        (.subs[] | select(.vars_in_scope | map(.var == "$self" and (.type == "HashRef" or .type == "ArrayRef" or .type == "Hash" or .type == "Array")) | any) | "\($p)::\(.name)")
      else empty end
  ' "$f" 2>/dev/null
done | sort -u

echo
echo "=== return_type_provenance distribution ==="
for f in "${files[@]}"; do
  jq -r '.subs[] | .return_type_provenance
    | if . == null then "null"
      elif type == "object" then (.kind // (keys[0]))
      else "other" end' "$f"
done | sort | uniq -c | sort -rn

echo
echo "=== analyzed: ${#files[@]} dumps in $DUMPS ==="
