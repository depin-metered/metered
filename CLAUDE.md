# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# Metered

Pay-per-byte billing and proof of service for Solana DePIN networks. Clients escrow USDC, sign cumulative off-chain receipts, and the node settles once per session with an ed25519-verified receipt. Staked nodes can be slashed by permissioned challengers.

Current phase: **Solana program core, Dec 10 to Dec 20, 2026.** Solo founder, about 20 h/week. Anything outside this phase is out of scope unless I ask.

## Phase goal and exit test

Exit test (Sun Dec 20): a script opens a 2 USDC session on devnet, submits one signed receipt for 50 MB, and node and client balances are exact to the smallest USDC unit (1 micro-USDC).

Early warning: if `settle_session` has no passing test by Wed Dec 16, ship settle against a fixed test signature first, then harden.

Never cut: one-transaction settlement with the ed25519 check. It is the whole pitch.

## Stack (decided)

- Native Solana program in Rust. **No Anchor.** Do not add `anchor-lang` or Anchor macros.
- Borsh for instruction data and account state.
- `solana-program` crate family, not Pinocchio.
- Tests: LiteSVM in Rust (`litesvm`, `litesvm-token`). Use `solana-test-validator` only for the devnet rehearsal.
- Payment token: a test USDC mint we create on devnet, 6 decimals, classic SPL Token program.

Check current crate versions with `cargo search <crate>` before adding a dependency. Keep `solana-*` crates on one matching minor version.

## Repo layout

<!-- GUESS: workspace layout; adjust once the repo exists -->
```
Cargo.toml                 # workspace
programs/metered/          # the on-chain program (cdylib + lib)
  src/lib.rs               # entrypoint only
  src/instruction.rs       # MeteredInstruction enum + Borsh
  src/state.rs             # Config, Node, Session accounts
  src/error.rs             # MeteredError -> ProgramError
  src/processor/           # one file per instruction
  src/ed25519.rs           # instruction introspection for receipts
  tests/                   # LiteSVM integration tests
crates/metered-sdk/        # Week 4, not this phase (receipt struct may start here)
scripts/                   # devnet scripts, exit test
docs/program-spec.md       # source of truth for accounts, seeds, instructions
docs/deployments.md        # log every devnet deploy: date, program id, commit
```

## Commands

| Task | Command |
|---|---|
| Build program | `cargo build-sbf --manifest-path programs/metered/Cargo.toml` |
| Test (needs a fresh build) | `cargo build-sbf --manifest-path programs/metered/Cargo.toml && cargo test -p metered` |
| One test (needs a fresh build too) | `cargo test -p metered --test settle_session -- <name>` |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format | `cargo fmt --all` |
| Devnet deploy | `/devnet-deploy` skill only; never ad hoc |

LiteSVM tests load `target/deploy/metered.so`. If a test fails after a program change, rebuild with `cargo build-sbf` before debugging.

## How to work here

- `docs/program-spec.md` is the source of truth. Change the spec first, then the code, in the same change. If code and spec disagree, stop and ask me.
- Build one instruction end to end at a time (spec, processor, happy-path test, failure tests). Use the `new-instruction` skill.
- Order for this phase: `init_config` → `register_node` → `open_session` → `settle_session` → `deregister_node`.
- Every instruction gets at least one test per check it makes (missing signer, wrong owner, wrong PDA, wrong mint, overflow).
- After finishing an instruction, run the `solana-security-reviewer` subagent on the diff.
- Keep diffs small. Do not refactor unrelated code.
- Mark anything you assumed with `// GUESS:` and list it in your summary.

## Program invariants (do not break)

- All token math in `u64` micro-USDC with `checked_*`. No floats. Round amounts owed to the node **down**.
- `amount_owed = min(deposit, cumulative_bytes * price_per_mb / 1_000_000)`, computed with a `u128` intermediate.
- Settlement closes the session: node paid, remainder refunded to client, escrow token account closed, session account closed, rent to client.
- Every account passed in is checked: signer, writable, owner, PDA derivation with stored bump, mint, token program id.
- Receipt signatures are verified only through the Ed25519 program instruction in the same transaction (instruction introspection), placed immediately before `settle_session` (`current_index - 1`). Never trust offsets without checking they point into that same instruction.
- Node and Session accounts reserve space for later phases (reputation, slashed total). Do not shrink them.

## Safety

- Never read, print or commit keypair files (`*.json` under `~/.config/solana`, `keys/`, `*-keypair.json`).
- Never use mainnet-beta. Devnet or localnet only.
- Ask before deploying, airdropping, pushing, or anything that spends SOL.
