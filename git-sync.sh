#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "Usage: $0 \"commit message\""
  exit 1
fi

commit_message="$1"
shift

# Stage all tracked and untracked changes
git add -A

# Commit with provided message; allow empty commits only if requested
if git diff --cached --quiet; then
  echo "No staged changes. Skipping commit."
else
  git commit -m "$commit_message"
fi

# Push to tracked upstream branch
git push "$@"
