---
paths:
  - "programs/**/tests/**/*.rs"
  - "scripts/**"
---

# Test rules

- LiteSVM integration tests, one file per instruction (`tests/register_node.rs`, ...), shared setup in `tests/common/mod.rs` (create mint, fund wallets, init config, register a node).
- Assert exact token balances in micro-USDC, never "greater than".
- For each failure test, assert the specific `MeteredError` code, not just that the tx failed.
- Build ed25519 instructions with `solana_sdk::ed25519_instruction::new_ed25519_instruction` (or the current equivalent; check the crate) for valid cases, and hand-build the bytes for the malformed-offset cases.
- Never skip, `#[ignore]` or delete a failing test to get green. Fix the code or ask me.
- Devnet scripts read the RPC URL from `METERED_RPC_URL` and refuse any URL containing `mainnet`.
