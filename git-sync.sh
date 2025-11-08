#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "Usage: $0 \"commit message\" [git push args...]"
  exit 1
fi

commit_message="$1"
shift

TOKEN_FILE="${HOME}/token.txt"
USERNAME="${GITHUB_USERNAME:-seydikemersuvemadenarama-del}"

if [ ! -f "$TOKEN_FILE" ]; then
  echo "Token file not found at ${TOKEN_FILE}."
  exit 1
fi

token="$(tr -d '\r\n' < "$TOKEN_FILE")"
if [ -z "$token" ]; then
  echo "Token file is empty."
  exit 1
fi

auth_header="$(printf "%s:%s" "$USERNAME" "$token" | base64)"

git add -A

if git diff --cached --quiet; then
  echo "No staged changes. Skipping commit."
else
  git commit -m "$commit_message"
fi

push_args=("$@")
if [ ${#push_args[@]} -eq 0 ]; then
  git -c http.extraheader="Authorization: Basic ${auth_header}" push
else
  git -c http.extraheader="Authorization: Basic ${auth_header}" push "${push_args[@]}"
fi

unset token auth_header
