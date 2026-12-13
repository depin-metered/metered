# Metered Claude Code harness (program core phase)

Drop these files at the root of the Metered repo, rename `.gitignore.example` to `.gitignore`, and run `claude` there.

| File | What it does |
|---|---|
| `CLAUDE.md` | Project context, stack, commands, invariants, safety rules. Loaded every session. |
| `docs/program-spec.md` | Accounts, PDA seeds, instructions, receipt format, ed25519 checks. Source of truth. |
| `.claude/rules/program.md`, `tests.md` | Path-scoped rules, loaded only when Claude touches program or test files. |
| `.claude/skills/new-instruction` | `/new-instruction settle_session`: spec, processor, tests, review, lint. |
| `.claude/skills/exit-test` | `/exit-test local` or `devnet`: the Dec 20 exit test. |
| `.claude/skills/devnet-deploy` | `/devnet-deploy`: manual only, tests and review before deploy, asks before spending SOL. |
| `.claude/skills/status` | `/status`: progress against the Dec 16 and Dec 20 checkpoints. |
| `.claude/agents/solana-security-reviewer.md` | Read-only reviewer for account, PDA, token and ed25519 bugs. |
| `.claude/agents/litesvm-test-writer.md` | Writes LiteSVM tests, only edits the tests folder. |
| `.claude/settings.json` | Allows cargo and read-only solana commands; asks before deploy, airdrop, commit, push; denies reading keypairs. |
| `.claude/hooks/guard-bash.sh` | Blocks mainnet, keypair reads, Anchor installs, broad `rm -rf`. |
| `.claude/hooks/format-rust.sh` | Runs rustfmt on every Rust file Claude edits. |

Needs: Rust, Solana CLI (Agave) with `cargo build-sbf`, `rustfmt`. `jq` is optional.

Note: the guard blocks any shell command containing the word "mainnet", including a `grep mainnet`. Loosen it in `guard-bash.sh` if that gets in the way.

Search the files for `GUESS` to find every assumption.
