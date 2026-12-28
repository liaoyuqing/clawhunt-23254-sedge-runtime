#!/usr/bin/env bash
# Evaluates a live solver workspace (default /app) by turning it into a patch
# against the pristine starter and running the same grader used for evidence.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
solver="${SOLVER_DIR:-/app}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp -r "$root/harness/starter/." "$work/"
cd "$work"
git init -q
git add -A
git -c user.email=task@example.invalid -c user.name=task commit -qm base
find "$work" -name target -type d -prune -exec rm -rf {} +
cp -r "$solver/." "$work/"
find "$work" -name target -type d -prune -exec rm -rf {} +
git add -A
git diff --cached --binary > "$work/candidate.patch"
cd "$root"
make eval ARM=candidate CAND="$work/candidate.patch"
