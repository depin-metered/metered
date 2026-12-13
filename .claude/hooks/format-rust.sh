#!/usr/bin/env bash
# PostToolUse hook: rustfmt any .rs file Claude just edited. Never blocks.
input="$(cat)"
if command -v jq >/dev/null 2>&1; then
  file="$(echo "$input" | jq -r '.tool_input.file_path // empty')"
else
  file="$(echo "$input" | sed -n 's/.*"file_path"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
fi
case "$file" in
  *.rs) [ -f "$file" ] && rustfmt --edition 2021 "$file" >/dev/null 2>&1 ;;
esac
exit 0
