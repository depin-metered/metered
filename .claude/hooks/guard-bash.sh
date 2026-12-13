#!/usr/bin/env bash
# PreToolUse hook for Bash: block mainnet use, keypair reads and Anchor.
# Exit 2 blocks the command and shows stderr to Claude.
input="$(cat)"

block() { echo "Blocked by .claude/hooks/guard-bash.sh: $1" >&2; exit 2; }

echo "$input" | grep -Eqi 'mainnet|api\.mainnet' \
  && block "mainnet is off limits in this repo. Use devnet or localnet."
echo "$input" | grep -Eq '(cat|less|head|tail|more|xxd|base64|cp|scp)[^"]*(\.config/solana|keypair|id\.json|/keys/)' \
  && block "do not read or copy keypair files. Pass keypair paths via env vars instead."
echo "$input" | grep -Eq 'cargo add[^"]*anchor|avm install|anchor init' \
  && block "this is a native Solana program. Anchor is not used."
echo "$input" | grep -Eq 'rm -rf[^"]*(\s|")(/|~|\$HOME)(\s|"|$)' \
  && block "refusing a broad rm -rf."
exit 0
