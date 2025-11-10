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

askpass_script="$(mktemp)"
trap 'rm -f "$askpass_script"' EXIT

cat > "$askpass_script" <<EOF
#!/usr/bin/env bash
case "\$1" in
  *[Uu]sername* ) printf '%s\n' "$USERNAME" ;;
  *[Pp]assword* ) printf '%s\n' "$token" ;;
  * ) exit 1 ;;
esac
EOF
chmod +x "$askpass_script"

git add -A

if git diff --cached --quiet; then
  echo "No staged changes. Skipping commit."
else
  git commit -m "$commit_message"
fi

push_args=("$@")
if [ ${#push_args[@]} -eq 0 ]; then
  GIT_TERMINAL_PROMPT=0 GIT_ASKPASS="$askpass_script" git push
else
  GIT_TERMINAL_PROMPT=0 GIT_ASKPASS="$askpass_script" git push "${push_args[@]}"
fi

unset token
