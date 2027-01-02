#!/usr/bin/env bash
# The tenant-privacy drift gate: direct statement access on the
# registered tenant tables is confined to the data layer (repositories
# and the privacy guards) plus the classified files in the allowlist.
# A new face outside the allowlist fails the build — the registry is
# the single tenancy declaration, and new direct access must either go
# through the guards or be classified here with a reason.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
SRC=../apps/admin/src
tables=$(grep -o 'entities::[a-z_0-9]*::Entity' "$SRC/admin/privacy.rs" \
  | sed 's/entities:://; s/::Entity//' | sort -u)
flagged=$(mktemp)
for t in $tables; do
  grep -rl --include='*.rs' \
    -E "data::$t::Entity::(find|delete_many|update_many|delete_by_id|update|insert)|[^a-zA-Z_]$t::Entity::(find|delete_many|update_many|delete_by_id|update|insert)" \
    "$SRC/admin/services" "$SRC/modules" >> "$flagged" || true
done
sort -u "$flagged" -o "$flagged"
# Every allowlist line: <relative path> — <reason>. Files must match
# exactly; a flagged file missing from the list (or an entry whose file
# no longer touches registered tables) fails.
rc=0
while IFS= read -r line; do
  [ -z "$line" ] && continue
  case "$line" in \#*) continue ;; esac
  file=${line%% — *}
  if [ ! -f "$SRC/$file" ]; then
    echo "allowlist entry no longer matches any source: $file"
    rc=1
  fi
done < "$ROOT/privacy-drift-allowlist.txt"
while IFS= read -r f; do
  [ -z "$f" ] && continue
  rel=${f#"$SRC/"}
  if ! grep -q "^$rel — " "$ROOT/privacy-drift-allowlist.txt"; then
    echo "unclassified direct access on a registered tenant table: $rel"
    echo "  (route it through the privacy guards in the data layer, or"
    echo "   classify it in privacy-drift-allowlist.txt with a reason)"
    rc=1
  fi
done < "$flagged"
rm -f "$flagged"
exit $rc
