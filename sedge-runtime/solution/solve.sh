#!/usr/bin/env bash
set -euo pipefail
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
target="${SOLVER_DIR:-/app}"
cd "$target"
if command -v git >/dev/null 2>&1; then
  git apply --whitespace=nowarn "$script_dir/reference.patch"
else
  patch -p1 < "$script_dir/reference.patch"
fi
echo "reference patch applied to $target"
