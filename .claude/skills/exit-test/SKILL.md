---
name: exit-test
description: Run or build the Dec 20 program-core exit test (2 USDC session, one signed 50 MB receipt, exact balances). Use when asked to check phase progress or run the exit test locally or on devnet.
argument-hint: [local|devnet]
---

Exit test for the program core phase. Target: `$ARGUMENTS` (use `local` if empty).

Scenario (values from the plan; price is a GUESS until confirmed):
- price_per_mb = 10_000 micro-USDC (0.01 USDC), deposit = 2_000_000 (2 USDC)
- client signs one receipt for 50_000_000 bytes (50 MB)
- expected: node receives 500_000 (0.5 USDC), client refunded 1_500_000, escrow and session closed

**local**: make sure `programs/metered/tests/exit_test.rs` exists and encodes exactly this scenario through all five instructions (init_config, register_node, open_session, settle_session, deregister_node). Create it if missing. Build with `cargo build-sbf` and run `cargo test -p metered --test exit_test`.

**devnet**: use `scripts/exit-test-devnet` (create it if missing; Rust binary or TS script, ask me which). It must:
- read `METERED_RPC_URL` and `METERED_PROGRAM_ID`, refuse URLs containing `mainnet`
- read keypair paths from env vars, never print key contents
- print before and after balances and the Solscan devnet link for each tx
- exit non-zero if any balance is off by even 1 micro-USDC

Ask me before running anything against devnet, since it spends devnet SOL.

Report: pass or fail, the balance table, and tx links.
