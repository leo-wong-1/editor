#!/usr/bin/env bash
# TODO: keyword in a comment
set -euo pipefail

readonly LIMIT=${1:-10}
declare -a names=("alpha" 'beta' $'gamma\n')

greet() {
  local name="$1"
  echo "Hello, ${name^^}! $(date +%Y) $((LIMIT * 2))"
}

for name in "${names[@]}"; do
  if [[ -n "$name" && "$name" != beta ]]; then
    greet "$name" | tee -a /tmp/out.log 2>/dev/null || true
  fi
done

case "$LIMIT" in
  [0-9]*) printf '%s\n' "number" ;;
  *) exit 1 ;;
esac

cat <<EOF
heredoc with $LIMIT
EOF
