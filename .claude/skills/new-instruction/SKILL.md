---
name: new-instruction
description: Add or rework one Metered program instruction end to end (spec, processor, tests, security review). Use when starting work on init_config, register_node, open_session, settle_session or deregister_node, or any new instruction.
argument-hint: <instruction_name>
---

Build the `$ARGUMENTS` instruction end to end. Do the steps in order and stop to ask me if the spec is unclear.

1. **Spec.** Read `docs/program-spec.md` for `$ARGUMENTS`. If accounts, seeds, data or checks are missing or marked GUESS, propose the exact text, update the spec, and tell me which guesses this instruction depends on.
2. **Plan.** List the accounts in order (with signer/writable flags), the checks in order, the CPIs, and the state changes. Keep it short.
3. **Instruction enum.** Add the variant and Borsh payload in `src/instruction.rs`, plus a client-side builder function that returns `Instruction` (the SDK will reuse it in Week 4).
4. **Processor.** Write `src/processor/$ARGUMENTS.rs` following `.claude/rules/program.md`. Wire it in the dispatcher.
5. **Build.** `cargo build-sbf --manifest-path programs/metered/Cargo.toml`. Fix warnings.
6. **Tests.** Use the `litesvm-test-writer` subagent for `tests/$ARGUMENTS.rs`. Run them; all must pass.
7. **Review.** Run the `solana-security-reviewer` subagent on the change. Fix critical and high findings, re-run tests, list the rest for me.
8. **Lint.** `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all`.
9. **Summary.** What changed, test count, open GUESSes, compute units used by the happy path (LiteSVM reports them).

Do not commit. I review and commit myself.
